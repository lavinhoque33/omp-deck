// The smoke gateway's application side: answers device requests from the fixtures, keeps
// subscriptions per connection, journals mutations (accepted → progress → outcome events) and
// pushes feed updates the way the real gateway does. Transport-free: `serve.ts` feeds it decoded
// records and sends what it emits; the unit test drives it directly.

import { createHash } from 'node:crypto';
import { type AppRecord, api } from '../../src/remote/index.ts';
import { feedKey, isS4Op } from '../../src/app/client.ts';
import * as fx from './fixtures.ts';

const MIB = 1024 * 1024;
const utf8 = (text: string): Uint8Array<ArrayBuffer> => new TextEncoder().encode(text) as Uint8Array<ArrayBuffer>;
const toB64 = (bytes: Uint8Array): string => Buffer.from(bytes).toString('base64');

export interface GatewayOptions {
  /** Whether the gateway announces slice 4 (`Welcome.features`). */
  s4: boolean;
  /** The PNG served for transcript images. */
  png: Uint8Array;
  /** Web Push VAPID public key (base64url), or none. */
  pushKey: string | null;
  /** Delay of each `upload_chunk` answer, ms. */
  uploadDelayMs: number;
  /** Delay before a journaled op's outcome, ms. */
  outcomeDelayMs: number;
  /** The version the gateway announces (null: the default for its variant). */
  version: string | null;
}

/** What a listing is compared with, as one word. */
const comparison = (what: api.CompareWith | null): string => (what === null ? 'uncommitted' : what.type === 'commit' ? what.id : 'branch');

export const DEFAULT_OPTIONS: GatewayOptions = {
  s4: true,
  png: new Uint8Array(0),
  pushKey: null,
  uploadDelayMs: 700,
  outcomeDelayMs: 450,
  version: null,
};

/** What a connection sends to its device. */
export type Sender = (records: AppRecord[]) => void;

interface Download {
  bytes: Uint8Array;
}

interface Upload {
  name: string;
  size: number;
  received: number;
}

/** Shared desktop state, the same for every connection. */
export class SmokeGateway {
  readonly opts: GatewayOptions;
  readonly t0 = Date.now();
  inbox = fx.inbox(this.t0);
  readonly epoch = '0badc0ffee0ddba11fee1dead5eed000';
  readonly #conns = new Set<SmokeConnection>();

  /** Device connections open right now (the e2e run checks that only the active desktop has one). */
  get connections(): number {
    return this.#conns.size;
  }

  nextSeq = 100;
  nextComment = 1_000;
  readonly outcomes = new Map<number, api.OutcomeView>();
  /** Shared model-picker preferences (the desktop's favorites, in starring order, and provider filter). */
  modelFavorites: string[] = [];
  modelProvider: string | null = null;
  /** Bookmarked (omp-pinned) session ids. */
  readonly bookmarks = new Set<string>();
  /** Whether the gateway lists `saved_review` (a desktop without it only takes the `review` op). */
  reviewSupported = true;
  /** Saved review comments (of the one project that has any). */
  comments: api.SavedComment[] = [];
  /** Whether the gateway lists `review_marks`. */
  marksSupported = true;
  /** Files marked as reviewed, by {@link comparison}. */
  readonly marks = new Map<string, api.FileMark[]>();
  /** The change ids the marks were sent with. */
  readonly marksSeen: (string | null)[] = [];
  /** While set, the answer to a `review_mark` waits for it. */
  marksHold: Promise<void> | null = null;
  /** Compared diffs asked for, as `<file> <with>`. */
  readonly comparedDiffs: string[] = [];
  /** Whether the gateway lists `session_index` (a desktop without it rejects the feed). */
  sessionIndexSupported = true;
  /** The whole session index served in pages; null derives it from the fixtures (bookmarks and deletions applied). */
  sessionIndex: api.SessionIndexEntry[] | null = null;
  /** Bumped by tests to change the index revision without changing any entry (call `changed('session_index')` after). */
  sessionIndexRevision = 0;
  /** Entries of one `session_index` page at most. */
  sessionIndexPage: number = api.MAX_SESSION_INDEX_PAGE;
  /** When defined, replaces `usage.usage.tightest_remaining` on the usage feed (0 included). */
  tightestRemaining: number | undefined = undefined;
  /** `recent_unix_ms` of the running feed's rows, by the session id a row holds. */
  readonly runningRecency = new Map<string, number>();
  holdRunning = false;
  /** Whether the gateway lists `editor_draft` (a desktop without it never gets the op). */
  editorDraft = true;
  /** The unsent text and image count in each session's desktop editor, by session id. */
  readonly editorDrafts = new Map<string, { text: string; images: number }>();
  /** How many `editor_draft` requests arrived (a copy is only ever the user's tap). */
  editorDraftAsks = 0;
  audio: ((signal: Extract<api.Op, { op: 'live_audio' }>) => Promise<api.Resp>) | null = null;
  /** While set, `editor_draft` answers wait for it (an old answer arriving late). */
  editorDraftHold: Promise<void> | null = null;
  /** Draft-clear confirmations omp is waiting on, by session id (listed on the live feed's `requests`). */
  readonly awaitingConfirm = new Map<string, api.OwnRequest>();
  /** The answers given to those confirmations: `proceed` true = clear and run. */
  readonly confirmAnswers: { request: number; proceed: boolean }[] = [];
  readonly agentCommands: Extract<api.Op, { op: 'agent_chat' | 'agent_kill' | 'agent_revive' }>[] = [];
  readonly pendingUi = new Map<string, api.UiRequestView | null>(fx.LIVE.map((spec) => [spec.session, spec.ui]));
  lastUiAnswer: api.UiAnswer | null = null;
  readonly activity = new Map<string, fx.LiveSpec['state']>(fx.LIVE.map((spec) => [spec.session, spec.state]));
  readonly extraItems = new Map<string, api.Item[]>();
  permissions: api.Permissions = { control: true, manage: true };
  workspaceSupported = true;
  teamSupported = true;
  recoverySupported = true;
  currentBranch = 'mobile-relay';
  checkpoints: api.CheckpointView[] = [
    { seq: 12, prompt: 'Split the launcher into command and configuration modules', safety: false, at_unix_ms: Date.now() - 300000 },
    { seq: 11, prompt: 'Keep the workspace environment on restart', safety: false, at_unix_ms: Date.now() - 1800000 },
  ];
  accounts: api.AccountView[] = ['Ada', 'Lin'].flatMap((name, i) => (['stored', 'routing'] as const).map(kind => ({
    id: `${kind}-${i}`, kind, provider: 'Anthropic', label: `${name.toLowerCase()}@example.org`, active: !i && kind === 'stored',
    manageable: true, metered: true, reserve: i ? null : 10, reclaim: null,
  })));
  preference: api.AccountChange | null = null;
  definitions = fx.definitions();
  /** Task agent listings sent so far: each names its entries anew, and only the last one's names are taken back. */
  agentListing = 0;
  models = fx.models();
  team = fx.teamRows();
  adminSupported = true;
  quota = 5;
  job: api.BackupJobView | null = null;
  readonly workspaceFlags = new Set<api.WorkspaceSwitch>([
    'open_session', 'notify', 'sessions', 'watch_session', 'send_prompt', 'wait_session', 'report',
    'fan_out', 'child_changes', 'checkpoints', 'check_app', 'check_omp', 'pressure',
  ]);
  profile: api.MemoryProfile = 'balanced';
  readonly customLimits: api.MemoryLimits = { agent_idle_secs: 60, max_idle_agents: 3, detached_secs: 300, cache_secs: 300, trim_secs: 90 };
  backupInterval: api.SyncInterval = 'daily';
  syncInterval: api.SyncInterval = 'hourly';
  readonly blobRequests: Extract<api.Op, { op: 'blob' }>[] = [];
  readonly forks = new Map<string, fx.LiveSpec>();
  readonly liveOverrides = new Map<string, api.LiveSession>();
  forkResumeFailure: string | null = null;
  uploadFailure: string | null = null;
  treeNav = false;
  prose: ((session: string, entry: string | null) => string) | null = null;
  treeListing: ((op: Extract<api.Op, { op: 'tree' }>) => Extract<api.Resp, { type: 'tree' }>) | null = null;
  navigate: ((op: Extract<api.Op, { op: 'navigate' }>) => api.DoneView) | null = null;
  navigateDelay: Promise<void> | null = null;
  readonly deleted = new Set<string>();
  readonly killed = new Set<string>();
  readonly staged = new Map<string, Set<string>>();
  readonly downloads = new Map<string, Download>();
  readonly uploads = new Map<string, Upload>();
  readonly finishedUploads = new Map<string, string>();
  #handles = 0;
  deviceName = 'Pixel 9';
  push: api.PushStateView = { subscribed: false, prefs: fx.DEFAULT_PREFS, since_unix_ms: null };
  appPhase: api.UpdatePhase = { state: 'idle' };
  ompChecking = false;
  backupBusy: string | null = null;
  backupDestination: api.BackupDestinationView = { kind: 'drive', label: 'Google Drive' };
  /** Controlled listing replies let browser tests hold an old destination response in flight. */
  backupListing: ((op: Extract<api.Op, { op: 'backup_list' | 'sync_backups' }>) => api.Resp | Promise<api.Resp>) | null = null;
  syncBusy: string | null = null;
  syncRows: api.SyncRowView[];
  usageFetching = false;
  /** Everything typed into any terminal view (the e2e run checks it). */
  terminalInput = '';

  constructor(opts: Partial<GatewayOptions> = {}) {
    this.opts = { ...DEFAULT_OPTIONS, ...opts };
    this.syncRows = fx.syncRows(this.t0);
  }

  connect(send: Sender, device: string, name: string): SmokeConnection {
    const conn = new SmokeConnection(this, send);
    this.#conns.add(conn);
    if (name.length > 0) this.deviceName = name;
    const welcome: api.Welcome = {
      protocol: api.PROTOCOL,
      gateway_version: this.opts.version ?? (this.opts.s4 ? '0.10.0' : '0.9.2'),
      epoch: this.epoch,
      device,
      name: this.deviceName,
      permissions: this.permissions,
      next_seq: this.nextSeq,
      limits: {
        max_message: api.MAX_REPLY + 5,
        window_bytes: api.WINDOW_BYTES,
        window_messages: api.WINDOW_MESSAGES,
        max_inflight: api.MAX_INFLIGHT,
        max_views: api.MAX_VIEWS,
        max_feeds: api.MAX_FEEDS,
      },
      features: this.opts.s4
        ? [
            api.FEATURE_S4,
            api.FEATURE_FORM,
            api.FEATURE_UI_RICH,
            api.FEATURE_PROGRESS,
            api.FEATURE_BOOKMARKS,
            ...(this.workspaceSupported ? [api.FEATURE_WORKSPACE] : []),
            ...(this.teamSupported ? [api.FEATURE_TEAM] : []),
            ...(this.recoverySupported ? [api.FEATURE_RECOVERY] : []),
            ...(this.adminSupported ? [api.FEATURE_ADMIN, api.FEATURE_RUNS, api.FEATURE_PUSH_ANSWERS, api.FEATURE_ONGOING] : []),
            ...(this.sessionIndexSupported ? [api.FEATURE_SESSION_INDEX] : []),
            ...(this.editorDraft ? [api.FEATURE_EDITOR_DRAFT] : []),
            ...(this.audio ? [api.FEATURE_LIVE_AUDIO] : []),
            ...(this.treeNav ? [api.FEATURE_TREE_NAV] : []),
            ...(this.prose ? [api.FEATURE_PROSE] : []),
            ...(this.reviewSupported ? [api.FEATURE_REVIEW] : []),
            ...(this.reviewSupported && this.marksSupported ? [api.FEATURE_REVIEW_MARKS] : []),
          ]
        : [],
    };
    if (this.opts.s4 && this.opts.pushKey !== null) welcome.push_key = this.opts.pushKey;
    send([{ kind: 'welcome', body: utf8(JSON.stringify(welcome)) }]);
    return conn;
  }

  disconnect(conn: SmokeConnection): void {
    this.#conns.delete(conn);
  }

  now(): number {
    return Date.now();
  }

  handle(prefix: string): string {
    return `${prefix}-${(++this.#handles).toString(16).padStart(6, '0')}`;
  }

  /** Appends `items` to `session`'s transcript; every connection following it gets the continuation. */
  append(session: string, items: api.Item[]): void {
    const start = this.items(session, null).length;
    this.extraItems.set(session, [...(this.extraItems.get(session) ?? []), ...items]);
    this.changed('live');
    for (const conn of this.#conns) conn.appended(session, start, items);
  }

  /** Re-sends every subscribed feed of `kind` to every connection. */
  changed(...kinds: api.Feed['feed'][]): void {
    for (const conn of this.#conns) conn.refresh(kinds);
  }

  liveSessions(): api.LiveSession[] {
    return [...fx.LIVE, ...this.forks.values()]
      .filter((spec) => !this.deleted.has(spec.session) && (spec.state !== 'exited' || !this.forks.has(spec.session)))
      .map((spec) => this.liveOverrides.get(spec.session)
        ?? fx.liveSession({ ...spec, ui: this.pendingUi.get(spec.session) ?? null, state: this.activity.get(spec.session) ?? spec.state }))
      .map((live) => (live.session !== null && this.bookmarks.has(live.session) ? { ...live, bookmarked: true } : live))
      .map((live) => {
        const waiting = live.session === null ? undefined : this.awaitingConfirm.get(live.session);
        return waiting === undefined ? live : { ...live, requests: [...live.requests, waiting] };
      });
  }

  specByLive(live: api.LiveRef): fx.LiveSpec | undefined {
    return fx.LIVE.find((spec) => fx.liveRef(spec).key === live.key)
      ?? [...this.forks.values()].find((spec) => spec.state !== 'exited' && fx.liveRef(spec).key === live.key);
  }

  items(session: string, agent: string | null): api.Item[] {
    return [...fx.transcript(this.t0, session, agent), ...(agent === null ? (this.extraItems.get(session) ?? []) : [])];
  }

  /** The index entries of the fixtures: every non-stub session, by project id then session id. */
  #derivedSessionIndex(now: number): api.SessionIndexEntry[] {
    const models = new Map(
      fx.inventory(now, null, Number.MAX_SAFE_INTEGER).entries.map((entry) => [`${entry.project}\n${entry.id}`, entry.stats?.model ?? null]),
    );
    return fx.projects(now)
      .flatMap((project) => fx.sessions(now, project.id, Number.MAX_SAFE_INTEGER).sessions
        .filter((session) => session.stub !== true && !this.deleted.has(session.id))
        .map((session): api.SessionIndexEntry => ({
          project: project.id,
          display: project.display,
          worktree: project.worktree,
          session: this.bookmarks.has(session.id) ? { ...session, bookmarked: true } : session,
          model: models.get(`${project.id}\n${session.id}`) ?? null,
        })))
      .sort((a, b) => (a.project === b.project ? (a.session.id < b.session.id ? -1 : a.session.id > b.session.id ? 1 : 0) : a.project < b.project ? -1 : 1));
  }

  #sessionIndexPage(offset: number): Extract<api.FeedValue, { feed: 'session_index' }> {
    const all = this.sessionIndex ?? this.#derivedSessionIndex(this.t0);
    // One revision per snapshot: any entry changing (added, removed, updated, pinned) or a test bump changes it.
    const revision = `${this.sessionIndexRevision}-${createHash('sha256').update(JSON.stringify(all)).digest('hex').slice(0, 16)}`;
    return { feed: 'session_index', offset, total: all.length, revision, entries: all.slice(offset, offset + this.sessionIndexPage) };
  }

  feedValue(feed: api.Feed): api.FeedValue | null {
    const now = this.t0;
    switch (feed.feed) {
      case 'projects':
        return { feed: 'projects', projects: fx.projects(now), truncated: false };
      case 'sessions': {
        // Bookmarked sessions lead the page, as the gateway sends them.
        const value = fx.sessions(now, feed.project, Number.MAX_SAFE_INTEGER);
        const kept = value.sessions
          .filter((s) => !this.deleted.has(s.id))
          .map((s) => (this.bookmarks.has(s.id) ? { ...s, bookmarked: true } : s));
        value.sessions = [...kept.filter((s) => s.bookmarked === true), ...kept.filter((s) => s.bookmarked !== true)].slice(0, feed.limit);
        return value;
      }
      case 'live':
        return { feed: 'live', sessions: this.liveSessions(), truncated: false };
      case 'inbox':
        return { feed: 'inbox', inbox: this.inbox, truncated: false };
      case 'cards':
        return { feed: 'cards', cards: feed.sessions.map((s) => fx.card(s)), truncated: false };
      case 'transcript': {
        const items = this.items(feed.session, feed.agent ?? null);
        const start = Math.max(0, items.length - feed.tail);
        return { feed: 'transcript', start, items: items.slice(start), reset: true };
      }
      case 'changes': {
        const value = fx.changes(feed.project);
        const staged = this.staged.get(feed.project);
        if (value.changes !== null && staged !== undefined) {
          value.changes.files = value.changes.files.map((f) => (staged.has(f.path) ? { ...f, staged: f.unstaged ?? f.staged ?? 'added', unstaged: null, untracked: false } : f));
        }
        return value;
      }
      case 'compared':
        return fx.compared(feed.with);
      case 'review':
        return { feed: 'review', comments: this.comments, truncated: false };
      case 'marks':
        return { feed: 'marks', files: this.marks.get(comparison(feed.with)) ?? [], truncated: false };
      case 'running': {
        if (this.holdRunning) return null;
        const value = fx.running(now);
        value.sessions = value.sessions
          .filter((r) => !this.killed.has(r.id))
          .map((r) => {
            const recent = r.sessions.map((id) => this.runningRecency.get(id)).find((at) => at !== undefined);
            return recent === undefined ? r : { ...r, recent_unix_ms: recent };
          });
        return value;
      }
      case 'session_index':
        return this.#sessionIndexPage(feed.offset);
      case 'inventory': {
        const value = fx.inventory(now, feed.project ?? null, feed.limit);
        value.entries = value.entries.filter((e) => !this.deleted.has(e.id)).map((e) => (this.bookmarks.has(e.id) ? { ...e, bookmarked: true } : e));
        return value;
      }
      case 'context': {
        const spec = this.specByLive(feed.live);
        return { feed: 'context', live: feed.live, context: spec === undefined ? null : fx.context(spec, this.now()) };
      }
      case 'usage': {
        const value = { ...fx.usage(now), fetching: this.usageFetching };
        if (this.tightestRemaining !== undefined && value.usage !== null) value.usage = { ...value.usage, tightest_remaining: this.tightestRemaining };
        return value;
      }
      case 'agents':
        return { feed: 'agents', session: feed.session, agents: fx.agents(now, feed.session), truncated: false };
      case 'worktrees': {
        const view = fx.worktrees(now, feed.project);
        if (view.worktree && !view.worktree.linked) view.worktree.branch = this.currentBranch;
        return view;
      }
      case 'accounts':
        return { feed: 'accounts', accounts: this.accounts, loading: false, error: null, truncated: false };
      case 'checkpoints':
        return { feed: 'checkpoints', items: this.checkpoints, repo: '~/PersProject/OmpDeck', error: null, truncated: false };
      case 'backup':
        return { ...fx.backupFeed(now, this.backupBusy), destination: this.backupDestination, interval: this.backupInterval };
      case 'sync':
        return { feed: 'sync', rows: this.syncRows, interval: this.syncInterval, busy: this.syncBusy, truncated: false };
      case 'admin': {
        const using_server = this.backupDestination.kind !== 'drive';
        return { feed: 'admin', quota_gib: this.quota, omp_found: true, live_control: true, gui_clients: 1,
          jobs: this.job ? 1 : 0, low_memory: false, using_server, drive_available: true, drive_signed_in: true,
          server: 'sftp://vault.example', alternative: using_server ? 'to-drive' : 'to-server', job: this.job };
      }
      case 'orchestration':
        return { feed: 'orchestration', rows: this.team, truncated: false };
      case 'workspace': {
        const performance = { agent_idle_secs: 420, max_idle_agents: 16, detached_secs: 0, cache_secs: 900, trim_secs: 0 };
        const effective = {
          inherit: { ...performance, detached_secs: this.workspaceFlags.has('inherit_parking') ? 300 : 0 },
          performance,
          balanced: { agent_idle_secs: 60, max_idle_agents: 3, detached_secs: 300, cache_secs: 300, trim_secs: 90 },
          saver: { agent_idle_secs: 15, max_idle_agents: 1, detached_secs: 120, cache_secs: 60, trim_secs: 30 },
          custom: this.customLimits,
        }[this.profile];
        return { feed: 'workspace', enabled: [...this.workspaceFlags], profile: this.profile, custom: this.customLimits, effective, under_pressure: false };
      }
      case 'updates':
        return fx.updates(now, this.appPhase, this.ompChecking);
      case 'device':
        return {
          feed: 'device',
          name: this.deviceName,
          permissions: this.permissions,
          push: this.push,
          gateway_version: this.opts.version ?? (this.opts.s4 ? '0.10.0' : '0.9.2'),
          mode: 'background',
        };
    }
  }

  /** Registers a download of `bytes`; answers its handle. */
  download(name: string, mime: string, bytes: Uint8Array, prefix = 'dl'): api.Resp {
    const download = this.handle(prefix);
    this.downloads.set(download, { bytes });
    return { type: 'download', download, name, mime, size: bytes.length };
  }

  exportHtml(session: string): Uint8Array {
    const rows = this.items(session, null)
      .map((item) => `<article class="${item.type}"><pre>${'text' in item ? item.text.replace(/[<&]/g, (c) => (c === '<' ? '&lt;' : '&amp;')) : item.type}</pre></article>`)
      .join('\n');
    // Large enough to need several 512 KiB chunks, like a real export with inlined assets.
    const filler = `<!-- ${'omp export padding '.repeat(80_000)} -->`;
    return utf8(`<!doctype html><html><head><meta charset="utf-8"><title>${session}</title></head><body>${rows}${filler}</body></html>`);
  }
}

/** One device connection: its subscriptions and terminal views. */
export class SmokeConnection {
  readonly #gw: SmokeGateway;
  readonly #send: Sender;
  readonly #subs = new Map<string, api.Feed>();
  readonly #views = new Map<number, string>();
  #nextView = 1;
  closed = false;

  constructor(gateway: SmokeGateway, send: Sender) {
    this.#gw = gateway;
    this.#send = send;
  }

  close(): void {
    this.closed = true;
    this.#gw.disconnect(this);
  }

  #emit(records: AppRecord[]): void {
    if (!this.closed) this.#send(records);
  }

  #event(event: api.Event): AppRecord {
    return { kind: 'event', body: utf8(JSON.stringify(event)) };
  }

  #reply(id: number, result: { ok: api.Resp } | { err: api.ApiError }): void {
    this.#emit([{ kind: 'reply', body: utf8(JSON.stringify({ id, ...result })) }]);
  }

  #sendFeed(feed: api.Feed): void {
    const value = this.#gw.feedValue(feed);
    if (value !== null) this.#emit([this.#event({ type: 'feed', feed, value })]);
  }

  refresh(kinds: readonly api.Feed['feed'][]): void {
    for (const feed of this.#subs.values()) if (kinds.includes(feed.feed)) this.#sendFeed(feed);
  }

  /** `session`'s transcript went on from item `start`. */
  appended(session: string, start: number, items: api.Item[]): void {
    for (const feed of this.#subs.values()) {
      if (feed.feed === 'transcript' && feed.session === session && (feed.agent ?? null) === null) {
        this.#emit([this.#event({ type: 'feed', feed, value: { feed: 'transcript', start, items, reset: false } })]);
      }
    }
  }

  receive(records: readonly AppRecord[]): void {
    for (const record of records) {
      switch (record.kind) {
        case 'request':
          this.#request(JSON.parse(new TextDecoder().decode(record.body)) as api.Request);
          break;
        case 'input':
          this.#input(record.view, record.ctrlC, record.bytes);
          break;
        default:
          break;
      }
    }
  }

  #input(view: number, ctrlC: boolean, bytes: Uint8Array): void {
    if (!this.#views.has(view)) return;
    const text = new TextDecoder().decode(bytes);
    this.#gw.terminalInput += ctrlC ? '^C' : text;
    const echo = ctrlC ? '^C\r\n\x1b[36m❯\x1b[0m ' : text.replace(/\r/g, '\r\n\x1b[2m(omp is thinking…)\x1b[0m\r\n\x1b[36m❯\x1b[0m ');
    this.#emit([{ kind: 't_output', view, bytes: utf8(echo) }]);
  }

  #request(request: api.Request): void {
    const bad = api.checkRequest(request);
    if (bad !== null) {
      this.#reply(request.id, { err: { code: 'bad_request', message: bad } });
      return;
    }
    const op = request.op;
    const gw = this.#gw;
    if (!gw.adminSupported && (op.op === 'push_test' || op.op === 'attachment_quota' || op.op === 'backup_destination'
      || op.op === 'backup_cancel' || (op.op === 'subscribe' && op.feed.feed === 'admin'))) {
      this.#reply(request.id, { err: { code: 'unsupported' } });
      return;
    }
    if (!gw.sessionIndexSupported && (op.op === 'subscribe' || op.op === 'unsubscribe') && op.feed.feed === 'session_index') {
      this.#reply(request.id, { err: { code: 'unsupported' } });
      return;
    }
    if (api.opClass(op) === 'manage' && !gw.permissions.manage) {
      this.#reply(request.id, { err: { code: 'not_allowed', need: 'manage' } });
      return;
    }
    if (!gw.opts.s4 && isS4Op(op)) {
      this.#reply(request.id, { err: { code: 'unsupported' } });
      return;
    }
    const seq = request.seq ?? null;
    if (seq !== null) {
      gw.nextSeq = Math.max(gw.nextSeq, seq + 1);
      this.#journal(request.id, seq, op);
      return;
    }
    const answer = this.#view(op);
    if (answer instanceof Promise) {
      void answer.then((result) => this.#reply(request.id, result));
    } else {
      this.#reply(request.id, answer);
    }
  }

  /** Non-journaled requests. */
  #view(op: api.Op): { ok: api.Resp } | { err: api.ApiError } | Promise<{ ok: api.Resp } | { err: api.ApiError }> {
    const gw = this.#gw;
    const unit = { ok: { type: 'unit' } } as const;
    switch (op.op) {
      case 'subscribe': {
        this.#subs.set(feedKey(op.feed), op.feed);
        queueMicrotask(() => this.#sendFeed(op.feed));
        return unit;
      }
      case 'unsubscribe':
        this.#subs.delete(feedKey(op.feed));
        return unit;
      case 'outcome':
        return { ok: { type: 'outcome', outcome: gw.outcomes.get(op.seq) ?? { state: 'unknown' } } };
      case 'models':
        return { ok: { type: 'models', models: gw.models, truncated: false, favorites: gw.modelFavorites, provider: gw.modelProvider } };
      case 'diff':
        return { ok: { type: 'diff', diff: { ...fx.diff(), change: `${op.file}#1` } } };
      case 'compared_diff':
        gw.comparedDiffs.push(`${op.file} ${comparison(op.with)}`);
        return { ok: { type: 'diff', diff: { ...fx.diff(), change: `${op.file}#1` } } };
      case 'review_history':
        return { ok: fx.history(gw.now()) };
      case 'attach': {
        const spec = gw.specByLive(op.live);
        if (spec === undefined) return { err: { code: 'stale', current: null } };
        const view = this.#nextView++;
        this.#views.set(view, spec.session);
        queueMicrotask(() =>
          this.#emit([
            { kind: 't_resize', view, cols: 80, rows: 24 },
            { kind: 't_snapshot', view, last: true, bytes: utf8(fx.terminalSnapshot(spec.title)) },
          ]),
        );
        return { ok: { type: 'attached', view, mode: op.mode } };
      }
      case 'detach':
        this.#views.delete(op.view);
        return unit;
      case 'ping':
        return { ok: { type: 'pong' } };
      case 'prose':
        if (gw.prose === null) return { err: { code: 'unsupported' } };
        return { ok: { type: 'text', text: gw.prose(op.session, op.entry), truncated: false } };
      case 'last_reply':
        return { ok: { type: 'text', text: fx.card(op.session).last_reply ?? '', truncated: false } };
      case 'live_audio':
        return gw.audio ? gw.audio(op).then(ok => ({ ok })) : { err: { code: 'unsupported' } };
      case 'editor_draft': {
        gw.editorDraftAsks++;
        if (!gw.editorDraft) return { err: { code: 'unsupported' } };
        const spec = gw.specByLive(op.live);
        if (spec === undefined) return { err: { code: 'stale', current: null } };
        if ((gw.activity.get(spec.session) ?? spec.state) === 'busy') return { err: { code: 'rejected', reason: { code: 'busy' } } };
        const held = gw.editorDrafts.get(spec.session) ?? { text: '', images: 0 };
        const answer = { ok: { type: 'editor_draft', text: held.text, images: held.images } } as const;
        return gw.editorDraftHold === null ? answer : gw.editorDraftHold.then(() => answer);
      }
      case 'export':
        return { ok: gw.download(`${op.session}.html`, 'text/html', gw.exportHtml(op.session)) };
      case 'blob':
        gw.blobRequests.push(op);
        if (op.blob.startsWith('x-')) return { err: { code: 'not_found', what: 'blob' } };
        if (!api.opAllowed(op, gw.permissions)) return { err: { code: 'not_allowed', need: 'control' } };
        return { ok: gw.download(`${op.blob}.png`, 'image/png', gw.opts.png, op.blob.startsWith('show-x-') ? 'dl-x' : 'dl') };
      case 'download': {
        if (!api.opAllowed(op, gw.permissions)) return { err: { code: 'not_allowed', need: 'control' } };
        const download = gw.downloads.get(op.download);
        if (download === undefined) return { err: { code: 'not_found', what: 'download' } };
        const end = Math.min(download.bytes.length, op.offset + api.MAX_TRANSFER_CHUNK);
        return { ok: { type: 'chunk', data: toB64(download.bytes.subarray(op.offset, end)), eof: end >= download.bytes.length } };
      }
      case 'tree':
        return { ok: gw.treeListing?.(op) ?? fx.tree(gw.t0, op.session, op.filter, op.cursor ?? null, op.limit) };
      case 'browse':
        return { ok: fx.browse(op.dir ?? null) };
      case 'usage_activity':
        return { ok: { type: 'activity', days: fx.activity(gw.t0, op.days) } };
      case 'usage_refresh':
        gw.usageFetching = true;
        gw.changed('usage');
        setTimeout(() => {
          gw.usageFetching = false;
          gw.changed('usage');
        }, 1_200);
        return unit;
      case 'local_branches':
        return { ok: { type: 'local_branches', current: gw.currentBranch, branches: ['main', 'mobile-relay', 'release/0.10'], truncated: false } };
      case 'accounts_refresh':
        gw.changed('accounts');
        return unit;
      case 'checkpoint_preview':
        return { ok: { type: 'checkpoint_preview', preview: `token-${op.seq}`, total: 3, truncated: false,
          files: [
            { path: 'crates/deck-core/src/launch.rs', old_path: null, added: 12, removed: 48, status: 'M' },
            { path: 'crates/deck-core/src/command.rs', old_path: null, added: 36, removed: 0, status: 'A' },
            { path: 'tests/launcher.rs', old_path: null, added: 8, removed: 2, status: 'M' },
          ] } };
      case 'agent_catalog': {
        const named = `${++gw.agentListing}~`;
        return { ok: { type: 'agent_catalog', dirs: gw.definitions.filter(d => d.scope !== 'Project' || d.id === op.project)
          .map(d => ({ ...d, id: named + d.id, agents: d.agents.map(a => ({ ...a, id: named + a.id })) })),
          roles: ['@smol = anthropic/claude-haiku-4-5'], settings_error: null, truncated: false } };
      }
      case 'omp_settings':
        return { ok: { type: 'omp_settings', groups: fx.ompSettings(), truncated: false } };
      case 'backup_list':
        return gw.backupListing === null
          ? { ok: { type: 'backup_list', hosts: fx.backupList(gw.t0), truncated: false } }
          : Promise.resolve(gw.backupListing(op)).then((ok) => ({ ok }));
      case 'sync_backups':
        return gw.backupListing === null
          ? { ok: { type: 'sync_backups', backups: fx.syncBackups(gw.t0, op.project ?? null), truncated: false } }
          : Promise.resolve(gw.backupListing(op)).then((ok) => ({ ok }));
      case 'presence':
        return unit;
      case 'push_subscribe':
      case 'push_android_subscribe':
        gw.push = { ...gw.push, subscribed: true, since_unix_ms: gw.now() };
        gw.changed('device');
        return unit;
      case 'push_unsubscribe':
        gw.push = { ...gw.push, subscribed: false, since_unix_ms: null };
        gw.changed('device');
        return unit;
      case 'push_test':
        return gw.push.subscribed ? unit : { err: { code: 'bad_request', message: 'Enable push first' } };
      case 'push_prefs':
        gw.push = { ...gw.push, prefs: op.prefs };
        gw.changed('device');
        return unit;
      case 'device_rename':
        gw.deviceName = op.name;
        gw.changed('device');
        return unit;
      case 'unpair':
        return unit;
      case 'upload_begin': {
        if (op.size > api.MAX_UPLOAD_FILE) return { err: { code: 'too_large' } };
        const upload = gw.handle('up');
        gw.uploads.set(upload, { name: op.name, size: op.size, received: 0 });
        return { ok: { type: 'upload', upload } };
      }
      case 'upload_chunk': {
        const upload = gw.uploads.get(op.upload);
        if (upload === undefined) return { err: { code: 'not_found', what: 'upload' } };
        if (op.offset !== upload.received) return { err: { code: 'bad_request', message: `expected offset ${upload.received}` } };
        if (gw.uploadFailure !== null) return { err: { code: 'failed', message: gw.uploadFailure } };
        const bytes = Buffer.from(op.data, 'base64').length;
        const { promise, resolve } = Promise.withResolvers<{ ok: api.Resp }>();
        setTimeout(() => {
          upload.received += bytes;
          if (upload.received >= upload.size) {
            gw.uploads.delete(op.upload);
            gw.finishedUploads.set(op.upload, upload.name);
          }
          resolve(unit);
        }, gw.opts.uploadDelayMs);
        return promise;
      }
      case 'upload_cancel':
        gw.uploads.delete(op.upload);
        return unit;
      case 'update_check':
        gw.ompChecking = true;
        gw.appPhase = { state: 'checking' };
        gw.changed('updates');
        setTimeout(() => {
          gw.ompChecking = false;
          gw.appPhase = { state: 'idle' };
          gw.changed('updates');
        }, 1_000);
        return unit;
      default:
        return { err: { code: 'bad_request', message: `${op.op} needs a seq` } };
    }
  }

  /** Journaled requests: `accepted`, optional progress, then the outcome event. */
  #journal(id: number, seq: number, op: api.Op): void {
    const gw = this.#gw;
    const previous = gw.outcomes.get(seq);
    this.#reply(id, { ok: { type: 'accepted', seq, duplicate: previous !== undefined } });
    if (previous !== undefined) return;
    gw.outcomes.set(seq, { state: 'running' });
    const steps = PROGRESS[op.op];
    const done = (outcome: api.OutcomeView) => {
      gw.outcomes.set(seq, outcome);
      this.#emit([this.#event({ type: 'outcome', seq, outcome })]);
    };
    const finish = () => {
      try {
        const outcome = this.#apply(op);
        if (op.op === 'review_mark' && gw.marksHold !== null) void gw.marksHold.then(() => done(outcome));
        else done(outcome);
      } catch (error) {
        done({ state: 'failed', message: error instanceof Error ? error.message : String(error) });
      }
    };
    if (op.op === 'navigate' && gw.navigateDelay !== null) {
      void gw.navigateDelay.then(finish);
      return;
    }
    if (steps === undefined) {
      setTimeout(finish, gw.opts.outcomeDelayMs);
      return;
    }
    const [stage, total] = steps;
    for (let step = 1; step <= 4; step++) {
      setTimeout(() => {
        this.#emit([this.#event({ type: 'progress', seq, stage, done: Math.round((total * step) / 4), total })]);
        if (op.op === 'app_update' && op.step === 'download') {
          gw.appPhase = { state: 'downloading', done: Math.round((total * step) / 4), total };
          gw.changed('updates');
        }
      }, step * 400);
    }
    setTimeout(finish, 5 * 400);
  }

  /** Applies a journaled op to the shared state and returns its outcome. */
  #apply(op: api.Op): api.OutcomeView {
    const gw = this.#gw;
    const ok = (result: api.DoneView): api.OutcomeView => ({ state: 'done', result });
    const unit = ok({ type: 'unit' });
    const someLive = (session: string): api.DoneView => {
      const spec = fx.LIVE.find((s) => s.session === session) ?? (fx.LIVE[1] as fx.LiveSpec);
      return { type: 'session', live: fx.liveRef(spec) };
    };
    switch (op.op) {
      case 'new_session':
      case 'new_session_in':
      case 'restart':
      case 'update_run':
        return ok(someLive('s-idle'));
      case 'resume': {
        const forked = gw.forks.get(op.session);
        if (forked === undefined) return ok(someLive(op.session));
        if (gw.forkResumeFailure !== null) return { state: 'failed', message: gw.forkResumeFailure };
        gw.forks.set(op.session, { ...forked, state: 'idle' });
        gw.changed('live');
        return ok({ type: 'session', live: fx.liveRef(forked) });
      }
      case 'worktree_create':
        return op.open ? ok(someLive('s-exited')) : unit;
      case 'review_mark': {
        const key = comparison(op.with);
        const others = (gw.marks.get(key) ?? []).filter((mark) => !op.files.some((file) => file.file === mark.path && file.side === mark.side));
        gw.marks.set(key, op.reviewed ? [...others, ...op.files.map((file) => ({ path: file.file, side: file.side, changed: false }))] : others);
        gw.marksSeen.push(...op.files.map((file) => file.seen));
        gw.changed('marks');
        return unit;
      }
      case 'review_add':
        gw.comments = [...gw.comments, { id: ++gw.nextComment, at: op.at, place: 'exact', text: op.text }];
        gw.changed('review');
        return unit;
      case 'review_text':
        gw.comments = gw.comments.map((c) => (c.id === op.comment ? { ...c, text: op.text } : c));
        gw.changed('review');
        return unit;
      case 'review_remove':
        gw.comments = gw.comments.filter((c) => !op.comments.includes(c.id));
        gw.changed('review');
        return unit;
      case 'prompt':
      case 'compose':
      case 'review_send':
      case 'review': {
        const spec = gw.specByLive(op.live);
        if (spec === undefined) return { state: 'rejected', reason: { code: 'stale', current: null } };
        let text: string;
        if (op.op === 'review') {
          text = `Review comments:\n${op.comments.map((c) => `- ${c.file}:${c.start}-${c.end}: ${c.text}`).join('\n')}${op.general ? `\n\n${op.general}` : ''}`;
        } else if (op.op === 'review_send') {
          const sent = gw.comments.filter((c) => op.comments.includes(c.id));
          text = `Review comments:\n${sent.map((c) => `- ${c.at === null ? '' : `${c.at.file}:${c.at.start}-${c.at.end}: `}${c.text}`).join('\n')}`;
          gw.comments = gw.comments.filter((c) => !op.comments.includes(c.id));
          gw.changed('review');
        } else {
          text = op.text;
        }
        const attachments = op.op === 'compose' ? op.attachments.map((a) => gw.finishedUploads.get(a) ?? a) : [];
        const shown = attachments.length === 0 ? text : `${attachments.map((a) => `"~/.local/share/omp-deck/attachments/${a}"`).join(' ')} ${text}`;
        gw.append(spec.session, [{ type: 'user', text: shown, from_agent: false, at_unix_ms: gw.now() }]);
        gw.activity.set(spec.session, 'busy');
        gw.changed('live');
        setTimeout(() => {
          gw.append(spec.session, [
            {
              type: 'assistant',
              text: `On it. ${attachments.length > 0 ? `I can see ${attachments.join(', ')}. ` : ''}Starting with the files you mentioned.`,
              model: spec.model,
              at_unix_ms: gw.now(),
            },
          ]);
          gw.activity.set(spec.session, spec.state === 'busy' ? 'busy' : 'idle');
          gw.changed('live');
        }, 1_500);
        return ok({ type: 'submitted', request: 1, label: op.op === 'review' || op.op === 'review_send' ? 'Review' : 'Prompt', delivery: { state: 'delivered' } });
      }
      case 'answer_ui': {
        const spec = gw.specByLive(op.live);
        if (spec === undefined) return { state: 'rejected', reason: { code: 'stale', current: null } };
        gw.lastUiAnswer = op.value;
        if (op.value.type === 'search') {
          const current = gw.pendingUi.get(spec.session);
          if (current?.extension?.kind !== 'search') return ok({ type: 'answered', applied: false });
          gw.pendingUi.set(spec.session, { ...current, options: [{ label: `Match ${op.value.query}`, description: null }],
            extension: { ...current.extension, query: op.value.query, revision: current.extension.revision + 1 } });
          gw.changed('live');
          return ok({ type: 'answered', applied: true });
        }
        // Like the desktop: the outcome event goes out first, the live feed refresh follows.
        setTimeout(() => {
          gw.pendingUi.set(spec.session, null);
          gw.activity.set(spec.session, 'busy');
          gw.changed('live');
        }, 50);
        setTimeout(() => {
          gw.activity.set(spec.session, 'idle');
          gw.changed('live');
        }, 2_000);
        return ok({ type: 'answered', applied: true });
      }
      case 'answer': {
        gw.confirmAnswers.push({ request: op.request, proceed: op.proceed });
        for (const [session, waiting] of gw.awaitingConfirm) if (waiting.request === op.request) gw.awaitingConfirm.delete(session);
        gw.changed('live');
        return ok({ type: 'answered', applied: true });
      }
      case 'delete_sessions':
        for (const session of op.sessions) gw.deleted.add(session);
        gw.changed('sessions', 'inventory', 'live', 'projects', 'session_index');
        return ok({ type: 'deleted', results: op.sessions.map((session) => ({ session, error: null })) });
      case 'move_session':
        return ok({ type: 'file', session: op.session });
      case 'copy_session':
      case 'fork_at': {
        const session = `${op.session}-${op.op === 'copy_session' ? 'copy' : 'fork'}`;
        const original = fx.LIVE.find((spec) => spec.session === op.session);
        if (original !== undefined) {
          gw.forks.set(session, { ...original, session, state: 'exited', ui: null, title: `${original.title} (fork)`, tmux: session });
        }
        return ok({ type: 'file', session });
      }
      case 'navigate':
        return gw.navigate === null ? unit : ok(gw.navigate(op));
      case 'running_kill':
        for (const id of op.ids) gw.killed.add(id);
        gw.changed('running');
        return ok({ type: 'killed', results: op.ids.map((id) => ({ id, error: null })) });
      case 'stage':
      case 'unstage': {
        const set = gw.staged.get(op.project) ?? new Set<string>();
        for (const file of op.files) op.op === 'stage' ? set.add(file) : set.delete(file);
        gw.staged.set(op.project, set);
        gw.changed('changes');
        return unit;
      }
      case 'backup_restore_prepare':
        return ok({ type: 'restore_plan', handle: 7, plan: fx.backupPlan(), truncated: false });
      case 'sync_restore_prepare':
        return ok({ type: 'restore_plan', handle: 8, plan: fx.syncPlan(gw.t0), truncated: false });
      case 'sync_set':
        gw.syncRows = gw.syncRows.map((row) => (row.project === op.project ? { ...row, parts: op.parts, excluded: op.excluded } : row));
        gw.changed('sync');
        return unit;
      case 'sync_add': {
        const display = op.dir.startsWith('dir:') ? op.dir.slice(4) : op.dir;
        gw.syncRows = [...gw.syncRows, { project: `p-${display.split('/').at(-1) ?? 'new'}`, display, parts: { omp: true, sessions: true, memory: true }, excluded: [], last_backup_unix_ms: null }];
        gw.changed('sync');
        return unit;
      }
      case 'sync_remove':
        gw.syncRows = gw.syncRows.filter((row) => row.project !== op.project);
        gw.changed('sync');
        return unit;
      case 'sync_backup':
        gw.syncRows = gw.syncRows.map((row) => (row.project === op.project ? { ...row, last_backup_unix_ms: gw.now() } : row));
        gw.changed('sync');
        return unit;
      case 'app_update':
        gw.appPhase = op.step === 'download' ? { state: 'idle' } : { state: 'needs_manual' };
        gw.changed('updates');
        return op.step === 'apply' ? { state: 'rejected', reason: { code: 'read_only' } } : unit;
      case 'interrupt':
      case 'stop':
      case 'kill': {
        const spec = gw.specByLive(op.live);
        if (spec !== undefined) gw.activity.set(spec.session, op.op === 'interrupt' ? 'idle' : 'exited');
        gw.changed('live');
        return unit;
      }
      case 'inbox_open':
      case 'inbox_dismiss':
      case 'inbox_clear': {
        if (!gw.permissions.control) throw new Error('Control required');
        const entries = op.op === 'inbox_clear' ? [] : gw.inbox.entries.filter(e =>
          e.live.key !== op.live.key || e.live.generation !== op.live.generation);
        const warns = entries.some(e => e.kind.type === 'error' || (e.kind.type === 'attention' && !e.agent_message));
        gw.inbox = { entries, warns, badge: entries.length ? String(entries.length) : null };
        gw.changed('inbox');
        return unit;
      }
      case 'attachment_quota':
        gw.quota = op.gib;
        gw.changed('admin');
        return unit;
      case 'backup_destination':
        if (gw.job || op.target !== (gw.backupDestination.kind === 'drive' ? 'to-server' : 'to-drive')) throw new Error('Destination changed or busy');
        gw.backupDestination = op.target === 'to-drive' ? { kind: 'drive', label: 'Google Drive' } : { kind: 'sftp', label: 'sftp://vault.example' };
        gw.changed('admin');
        gw.changed('backup');
        gw.changed('sync');
        return unit;
      case 'backup_cancel':
        if (!gw.job?.cancellable || gw.job.id !== op.job) throw new Error('Job ended');
        gw.job = null;
        gw.changed('admin');
        return unit;
      case 'checkpoint_restore': {
        if (op.preview !== `token-${op.seq}` || gw.activity.get(op.session) !== 'idle') return { state: 'failed', message: 'Review again' };
        const safety = gw.checkpoints[0]!.seq + 1;
        gw.checkpoints = [{ seq: safety, prompt: `Before rollback to checkpoint ${op.seq}`, safety: true, at_unix_ms: Date.now() }, ...gw.checkpoints];
        gw.changed('checkpoints');
        return ok({ type: 'checkpoint_restored', safety, changed: 3 });
      }
      case 'switch_branch':
        if (gw.currentBranch !== op.current) return { state: 'failed', message: 'Branch changed' };
        gw.currentBranch = op.branch;
        gw.changed('worktrees');
        return unit;
      case 'account_change': {
        const c = op.change;
        if (c.type === 'prefer') gw.preference = c;
        if (c.type === 'logout') gw.accounts = gw.accounts.filter(a => a.id !== c.id);
        if (c.type === 'order') gw.accounts = [...gw.accounts.filter(a => a.kind !== 'routing'), ...c.rules.map(r => ({ ...gw.accounts.find(a => a.id === r.id)!, ...r }))];
        gw.changed('accounts');
        return unit;
      }
      case 'agent_change': {
        const c = op.change;
        const [listing, target] = op.target.split('~');
        const dir = gw.definitions.find(d => d.id === target || d.agents.some(a => a.id === target));
        if (!dir || listing !== String(gw.agentListing)) throw new Error('Reload Task agents before editing');
        const agent = dir.agents.find(a => a.id === target);
        if (c.type === 'create' || c.type === 'customize') {
          if (dir.agents.some(a => a.name === c.name)) throw new Error('Already exists');
          const source = gw.definitions.find(d => d.scope === 'Bundled')!.agents.find(a => a.name === c.name);
          const id = `${dir.id}:${c.name}`;
          dir.agents.push(c.type === 'customize' ? { ...source!, id } : { id, name: c.name, prompt: c.body, description: c.description,
            thinking: null, model: c.model, disabled: false, issue: null, model_override: null });
        } else if (agent) {
          if (c.type === 'model') agent.model = c.model;
          if (c.type === 'prompt') agent.prompt = c.body;
          if (c.type === 'delete') dir.agents.splice(dir.agents.indexOf(agent), 1);
          for (const a of gw.definitions.flatMap(d => d.agents).filter(a => a.name === agent.name)) {
            if (c.type === 'enabled') a.disabled = !c.on;
            if (c.type === 'override') a.model_override = c.model;
          }
        }
        return unit;
      }
      case 'workspace_set': {
        const change = op.change;
        switch (change.type) {
          case 'switch':
            if (change.on) gw.workspaceFlags.add(change.key);
            else gw.workspaceFlags.delete(change.key);
            break;
          case 'limit': gw.customLimits[change.key] = change.value; break;
          case 'profile': gw.profile = change.profile; break;
          case 'backup': gw.backupInterval = change.interval; gw.changed('backup'); return unit;
          case 'sync': gw.syncInterval = change.interval; gw.changed('sync'); return unit;
        }
        gw.changed('workspace');
        return unit;
      }
      case 'model_favorite':
        gw.modelFavorites = op.favorite
          ? gw.modelFavorites.includes(op.selector) ? gw.modelFavorites : [...gw.modelFavorites, op.selector]
          : gw.modelFavorites.filter((selector) => selector !== op.selector);
        return unit;
      case 'model_provider':
        gw.modelProvider = op.provider ?? null;
        return unit;
      case 'agent_chat':
      case 'agent_kill':
      case 'agent_revive':
        gw.agentCommands.push(op);
        return unit;
      case 'set_bookmark':
        if (op.bookmarked) gw.bookmarks.add(op.session);
        else gw.bookmarks.delete(op.session);
        gw.changed('sessions', 'live', 'inventory', 'session_index');
        return unit;
      default:
        return unit;
    }
  }
}

/** Long-running ops report progress: stage and total. */
const PROGRESS: Partial<Record<api.OpName, readonly [string, number]>> = {
  backup_run: ['uploading', 4_812_331],
  sync_backup: ['packing', 38_400_000],
  update_run: ['installing', 4],
  app_update: ['downloading', 84 * MIB],
  backup_restore_apply: ['restoring', 12],
  sync_restore_apply: ['restoring', 5],
  worktree_finish: ['merging', 3],
};
