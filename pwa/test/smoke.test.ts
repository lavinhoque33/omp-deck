// The smoke gateway's answers decode with the device's own wire validators: every feed, every
// view op, and the journaled flow (accepted → outcome event).

import { describe, expect, test } from 'bun:test';
import { type AppRecord, api } from '../src/remote/index.ts';
import * as fx from './smoke/fixtures.ts';
import { SmokeGateway } from './smoke/gateway.ts';

const encoder = new TextEncoder();

class Recorder {
  readonly replies: api.Reply[] = [];
  readonly events: api.Event[] = [];
  readonly term: AppRecord[] = [];
  welcome: api.Welcome | null = null;
  #waiters: (() => void)[] = [];

  readonly send = (records: AppRecord[]): void => {
    for (const record of records) {
      if (record.kind === 'welcome') this.welcome = api.decodeWelcome(record.body);
      else if (record.kind === 'reply') this.replies.push(api.decodeReply(record.body));
      else if (record.kind === 'event') this.events.push(api.decodeEvent(record.body));
      else this.term.push(record);
    }
    for (const wake of this.#waiters.splice(0)) wake();
  };

  /** Resolves once `ready()` holds (re-checked after every message). */
  async until(ready: () => boolean): Promise<void> {
    while (!ready()) {
      const { promise, resolve } = Promise.withResolvers<void>();
      this.#waiters.push(resolve);
      await promise;
    }
  }

  reply(id: number): api.Reply {
    const found = this.replies.find((reply) => reply.id === id);
    if (found === undefined) throw new Error(`no reply ${id}`);
    return found;
  }
}

interface Rig {
  gateway: SmokeGateway;
  recorder: Recorder;
  send: (op: api.Op, seq?: number | null) => number;
}

function setup(s4 = true): Rig {
  const gateway = new SmokeGateway({ s4, png: Uint8Array.of(0x89, 0x50, 0x4e, 0x47), pushKey: s4 ? 'BAAA' : null, uploadDelayMs: 0, outcomeDelayMs: 0 });
  const recorder = new Recorder();
  const conn = gateway.connect(recorder.send, 'd-0123456789abcdef', 'Pixel 9');
  let id = 0;
  const send = (op: api.Op, seq: number | null = null): number => {
    const request: api.Request = { id: ++id, seq, op };
    expect(api.checkRequest(request)).toBeNull();
    conn.receive([{ kind: 'request', body: encoder.encode(api.requestJson(request)) }]);
    return request.id;
  };
  return { gateway, recorder, send };
}

const LIVE = fx.liveRef(fx.LIVE[1] as fx.LiveSpec);

const FEEDS: api.Feed[] = [
  { feed: 'projects' },
  { feed: 'sessions', project: 'p-ompdeck', limit: 50 },
  { feed: 'live' },
  { feed: 'inbox' },
  { feed: 'cards', sessions: ['s-convo', 's-idle'] },
  { feed: 'transcript', session: 's-convo', tail: 200 },
  { feed: 'transcript', session: 's-convo', agent: 'PwaHarness', tail: 200 },
  { feed: 'changes', project: 'p-ompdeck' },
  { feed: 'changes', project: 'p-infra' },
  { feed: 'running' },
  { feed: 'inventory', limit: 100 },
  { feed: 'context', live: LIVE },
  { feed: 'usage' },
  { feed: 'agents', session: 's-convo' },
  { feed: 'worktrees', project: 'p-ompdeck-wt' },
  { feed: 'backup' },
  { feed: 'sync' },
  { feed: 'updates' },
  { feed: 'device' },
  { feed: 'workspace' },
  { feed: 'admin' },
  { feed: 'session_index', offset: 0 },
];

const VIEW_OPS: [api.Op, api.Resp['type']][] = [
  [{ op: 'models' }, 'models'],
  [{ op: 'diff', project: 'p-ompdeck', file: 'pwa/src/app/client.ts', side: 'unstaged' }, 'diff'],
  [{ op: 'attach', live: LIVE, mode: 'control' }, 'attached'],
  [{ op: 'ping' }, 'pong'],
  [{ op: 'last_reply', session: 's-convo' }, 'text'],
  [{ op: 'editor_draft', live: LIVE }, 'editor_draft'],
  [{ op: 'export', session: 's-convo' }, 'download'],
  [{ op: 'blob', session: 's-convo', blob: fx.IMAGE_BLOB }, 'download'],
  [{ op: 'tree', session: 's-convo', filter: 'default', limit: 10 }, 'tree'],
  [{ op: 'browse' }, 'dir'],
  [{ op: 'browse', dir: 'dir:~/PersProject' }, 'dir'],
  [{ op: 'usage_activity', days: 371 }, 'activity'],
  [{ op: 'omp_settings' }, 'omp_settings'],
  [{ op: 'backup_list' }, 'backup_list'],
  [{ op: 'sync_backups' }, 'sync_backups'],
  [{ op: 'presence', visible: true }, 'unit'],
  [{ op: 'push_prefs', prefs: fx.DEFAULT_PREFS }, 'unit'],
  [{ op: 'device_rename', name: 'Work phone' }, 'unit'],
  [{ op: 'upload_begin', name: 'a.png', mime: 'image/png', size: 3 }, 'upload'],
];

describe('smoke gateway', () => {
  test('the Welcome announces optional phone features and a push key, or neither for an old desktop', () => {
    expect(setup().recorder.welcome).toMatchObject({
      features: expect.arrayContaining(['s4', 'form', 'ui_rich', 'progress', 'bookmarks', 'editor_draft', 'workspace_settings']),
      push_key: 'BAAA',
    });
    const old = setup(false).recorder.welcome;
    expect(old?.features).toEqual([]);
    expect(old?.push_key).toBeUndefined();
  });

  test('every feed value decodes', async () => {
    const { recorder, send } = setup();
    for (const feed of FEEDS) send({ op: 'subscribe', feed });
    await recorder.until(() => recorder.events.length >= FEEDS.length);
    const feeds = recorder.events.flatMap((event) => (event.type === 'feed' ? [event.value.feed] : []));
    expect(new Set(feeds)).toEqual(new Set(FEEDS.map((feed) => feed.feed)));
    expect(setup().recorder.welcome?.features).toContain('session_index');
    const transcript = recorder.events.find((event) => event.type === 'feed' && event.value.feed === 'transcript');
    expect(transcript?.type === 'feed' && transcript.value.feed === 'transcript' && transcript.value.items.some((item) => item.type === 'tool_call' && item.args_value !== undefined)).toBe(true);
    const live = recorder.events.find((event) => event.type === 'feed' && event.value.feed === 'live');
    const kinds = live?.type === 'feed' && live.value.feed === 'live' ? live.value.sessions.flatMap((s) => (s.pending_ui ?? []).map((u) => `${u.kind}${u.multi ? '+' : ''}`)) : [];
    expect(kinds.sort()).toEqual(['approve', 'ask', 'confirm', 'editor', 'input', 'select', 'select+']);
  });

  test('every view op answers with its reply type', async () => {
    const { recorder, send } = setup();
    const ids = VIEW_OPS.map(([op]) => send(op));
    await recorder.until(() => recorder.replies.length >= ids.length);
    VIEW_OPS.forEach(([op, type], index) => {
      const reply = recorder.reply(ids[index] ?? 0);
      expect([op.op, 'ok' in reply ? reply.ok.type : reply.err.code]).toEqual([op.op, type]);
    });
    await recorder.until(() => recorder.term.length >= 2);
    expect(recorder.term.map((record) => record.kind)).toEqual(['t_resize', 't_snapshot']);
  });

  test('a download is pulled in chunks to eof', async () => {
    const { recorder, send } = setup();
    const id = send({ op: 'export', session: 's-convo' });
    await recorder.until(() => recorder.replies.length === 1);
    const reply = recorder.reply(id);
    if (!('ok' in reply) || reply.ok.type !== 'download') throw new Error('no download');
    const { download, size } = reply.ok;
    let offset = 0;
    for (;;) {
      const chunkId = send({ op: 'download', download, offset });
      await recorder.until(() => recorder.replies.some((r) => r.id === chunkId));
      const chunk = recorder.reply(chunkId);
      if (!('ok' in chunk) || chunk.ok.type !== 'chunk') throw new Error('no chunk');
      offset += Buffer.from(chunk.ok.data, 'base64').length;
      if (chunk.ok.eof) break;
    }
    expect(size).toBeGreaterThan(api.MAX_TRANSFER_CHUNK);
    expect(offset).toBe(size);
  });

  test('journaled ops answer accepted, then their outcome event', async () => {
    const { recorder, send } = setup();
    const journaled: api.Op[] = [
      { op: 'answer_ui', live: fx.liveRef(fx.LIVE[2] as fx.LiveSpec), request: 'u-11', value: { type: 'choice', index: 1 } },
      { op: 'prompt', live: LIVE, text: 'hello' },
      { op: 'running_kill', ids: ['r-00ff00ff00ff00ff'] },
      { op: 'sync_restore_prepare', backup: 'sb-p-ompdeck-laptop', target: { type: 'project', project: 'p-ompdeck' }, parts: { omp: true, sessions: true, memory: true } },
      { op: 'backup_restore_prepare', id: 'drv-laptop-3' },
      { op: 'delete_sessions', sessions: ['s-old-2'] },
      { op: 'new_session_in', dir: 'dir:~/code/website' },
    ];
    journaled.forEach((op, index) => send(op, 100 + index));
    await recorder.until(() => recorder.events.filter((event) => event.type === 'outcome').length >= journaled.length);
    for (const reply of recorder.replies) expect('ok' in reply && reply.ok.type).toBe('accepted');
    const results = recorder.events.flatMap((event) => (event.type === 'outcome' && event.outcome.state === 'done' ? [event.outcome.result.type] : []));
    expect(results.sort()).toEqual((['answered', 'deleted', 'killed', 'restore_plan', 'restore_plan', 'session', 'submitted'] as const).toSorted());
  });

  test('model preferences are explicit desired state, kept in starring order, and read back with the catalog', async () => {
    const { recorder, send } = setup();
    const ops: api.Op[] = [
      { op: 'model_favorite', selector: 'openai/gpt-5.1', favorite: true },
      { op: 'model_favorite', selector: 'google/gemini-3-pro', favorite: true },
      { op: 'model_favorite', selector: 'openai/gpt-5.1', favorite: true },
      { op: 'model_favorite', selector: 'gone/missing', favorite: false },
      { op: 'model_provider', provider: 'google' },
    ];
    ops.forEach((op, index) => send(op, 200 + index));
    await recorder.until(() => recorder.events.filter((event) => event.type === 'outcome').length >= ops.length);
    const models = send({ op: 'models' });
    await recorder.until(() => recorder.replies.some((reply) => reply.id === models));
    const reply = recorder.reply(models);
    if (!('ok' in reply) || reply.ok.type !== 'models') throw new Error('no models');
    expect(reply.ok.favorites).toEqual(['openai/gpt-5.1', 'google/gemini-3-pro']);
    expect(reply.ok.provider).toBe('google');
    expect(reply.ok.models.map((model) => model.provider)).toEqual(['anthropic', 'anthropic', 'anthropic', 'google', 'openai']);
  });

  test('editor_draft answers the held text and images only on request, never while busy', async () => {
    const { gateway, recorder, send } = setup();
    gateway.editorDrafts.set('s-idle', { text: 'Review this\n  and that', images: 1 });
    gateway.editorDrafts.set('s-convo', { text: 'withdrawn', images: 0 });
    const busy = fx.liveRef(fx.LIVE[0] as fx.LiveSpec);
    const ids = [send({ op: 'editor_draft', live: LIVE }), send({ op: 'editor_draft', live: busy }), send({ op: 'editor_draft', live: { key: 'gone', generation: 1 } })];
    await recorder.until(() => recorder.replies.length === ids.length);
    expect(recorder.reply(ids[0] ?? 0)).toEqual({ id: ids[0] ?? 0, ok: { type: 'editor_draft', text: 'Review this\n  and that', images: 1 } });
    expect(recorder.reply(ids[1] ?? 0)).toEqual({ id: ids[1] ?? 0, err: { code: 'rejected', reason: { code: 'busy' } } });
    expect(recorder.reply(ids[2] ?? 0)).toEqual({ id: ids[2] ?? 0, err: { code: 'stale', current: null } });
    // Draft text is never on a feed.
    send({ op: 'subscribe', feed: { feed: 'live' } });
    await recorder.until(() => recorder.events.length === 1);
    expect(JSON.stringify(recorder.events)).not.toContain('Review this');
  });

  test('a desktop that does not list editor_draft refuses it', async () => {
    const { gateway, recorder, send } = setup();
    gateway.editorDraft = false;
    const id = send({ op: 'editor_draft', live: LIVE });
    await recorder.until(() => recorder.replies.length === 1);
    expect(recorder.reply(id)).toEqual({ id, err: { code: 'unsupported' } });
    expect(setup().gateway.editorDraft).toBe(true);
  });

  test('a draft-clear confirmation rides the live feed until it is answered', async () => {
    const { gateway, recorder, send } = setup();
    gateway.awaitingConfirm.set('s-idle', { request: 41, seq: 9, label: 'Compact', delivery: { state: 'awaiting_confirm', draft: 'half\ntyped' } });
    send({ op: 'subscribe', feed: { feed: 'live' } });
    await recorder.until(() => recorder.events.length === 1);
    const first = recorder.events[0];
    const waiting = first?.type === 'feed' && first.value.feed === 'live' ? first.value.sessions.find((s) => s.session === 's-idle')?.requests : [];
    expect(waiting?.map((r) => r.delivery.state)).toEqual(['awaiting_confirm']);
    send({ op: 'answer', live: LIVE, request: 41, proceed: false }, 300);
    await recorder.until(() => recorder.events.length >= 3);
    expect(gateway.confirmAnswers).toEqual([{ request: 41, proceed: false }]);
    expect(gateway.awaitingConfirm.size).toBe(0);
  });

  test('an old desktop refuses s4 ops as unsupported', async () => {
    const { recorder, send } = setup(false);
    const id = send({ op: 'omp_settings' });
    await recorder.until(() => recorder.replies.length === 1);
    expect(recorder.reply(id)).toEqual({ id, err: { code: 'unsupported' } });
  });
});

describe('smoke gateway session index', () => {
  type IndexValue = Extract<api.FeedValue, { feed: 'session_index' }>;
  /** The newest value of the page at `offset`, once it arrives. */
  async function page(rig: Rig, offset: number, after = 0): Promise<IndexValue> {
    await rig.recorder.until(() => pages(rig, offset).length > after);
    return pages(rig, offset).at(-1) as IndexValue;
  }
  function pages(rig: Rig, offset: number): IndexValue[] {
    return rig.recorder.events.flatMap((event) =>
      event.type === 'feed' && event.value.feed === 'session_index' && event.value.offset === offset ? [event.value] : []);
  }
  const subscribe = (rig: Rig, offset: number): void => {
    rig.send({ op: 'subscribe', feed: { feed: 'session_index', offset } });
  };

  test('derives every non-stub session of every project, ordered by project then session id, with models', async () => {
    const rig = setup();
    subscribe(rig, 0);
    const value = await page(rig, 0);
    const expected = fx.projects(0)
      .flatMap((p) => fx.sessions(0, p.id, Number.MAX_SAFE_INTEGER).sessions.filter((s) => s.stub !== true).map((s) => [p.id, s.id]))
      .toSorted((a, b) => (a[0] === b[0] ? Number((a[1] as string) > (b[1] as string)) * 2 - 1 : Number((a[0] as string) > (b[0] as string)) * 2 - 1));
    expect(value.entries.map((e) => [e.project, e.session.id])).toEqual(expected);
    expect(value.total).toBe(value.entries.length);
    expect(value.entries.some((e) => e.session.stub === true)).toBe(false);
    expect(value.entries.every((e) => e.model === 'anthropic/claude-opus-4-5')).toBe(true);
    expect(new Set(value.entries.map((e) => e.project)).size).toBe(fx.projects(0).length);
    expect(value.entries.find((e) => e.project === 'p-ompdeck-wt')?.worktree).toBe(true);
  });

  test('pages key off the whole index, share one revision, and the last page ends at total', async () => {
    const rig = setup();
    rig.gateway.sessionIndexPage = 3;
    subscribe(rig, 0);
    const first = await page(rig, 0);
    expect(first.entries).toHaveLength(3);
    subscribe(rig, 3);
    const second = await page(rig, 3);
    const tail = first.total - 3;
    expect(second.offset).toBe(3);
    expect(second.revision).toBe(first.revision);
    expect(second.total).toBe(first.total);
    expect(second.entries.map((e) => e.session.id)).not.toContain(first.entries[0]?.session.id);
    subscribe(rig, first.total);
    expect((await page(rig, first.total)).entries).toEqual([]);
    expect(tail).toBeGreaterThan(3);
  });

  test('bookmarks and deletions change the revision and the entries, and push the feed again', async () => {
    const rig = setup();
    subscribe(rig, 0);
    const base = await page(rig, 0);
    const target = base.entries[1] as api.SessionIndexEntry;
    rig.send({ op: 'set_bookmark', session: target.session.id, bookmarked: true }, 100);
    const pinned = await page(rig, 0, 1);
    expect(pinned.revision).not.toBe(base.revision);
    expect(pinned.entries.find((e) => e.session.id === target.session.id)?.session.bookmarked).toBe(true);
    expect(pinned.entries.map((e) => e.session.id)).toEqual(base.entries.map((e) => e.session.id));
    rig.send({ op: 'delete_sessions', sessions: [target.session.id] }, 101);
    const deleted = await page(rig, 0, 2);
    expect(deleted.total).toBe(base.total - 1);
    expect(deleted.revision).not.toBe(pinned.revision);
    expect(deleted.entries.map((e) => e.session.id)).not.toContain(target.session.id);
    rig.send({ op: 'set_bookmark', session: target.session.id, bookmarked: false }, 102);
    await rig.recorder.until(() => pages(rig, 0).length >= 4);
    expect(pages(rig, 0).at(-1)?.revision).toBe(deleted.revision);
  });

  test('a test bump changes only the revision; an override is served as given', async () => {
    const rig = setup();
    subscribe(rig, 0);
    const base = await page(rig, 0);
    rig.gateway.sessionIndexRevision = 1;
    rig.gateway.changed('session_index');
    const bumped = await page(rig, 0, 1);
    expect(bumped.revision).not.toBe(base.revision);
    expect(bumped.entries).toEqual(base.entries);
    const only: api.SessionIndexEntry = {
      project: 'p-x', display: '~/x', worktree: false, model: null,
      session: { id: 's-x', title: 'X', first_prompt: null, modified_unix_ms: 5 },
    };
    rig.gateway.sessionIndex = [only];
    rig.gateway.changed('session_index');
    const custom = await page(rig, 0, 2);
    expect(custom.entries).toEqual([only]);
    expect(custom.total).toBe(1);
    expect(custom.revision).not.toBe(bumped.revision);
  });

  test('a desktop without the feature refuses the subscription', async () => {
    const rig = setup();
    rig.gateway.sessionIndexSupported = false;
    const id = rig.send({ op: 'subscribe', feed: { feed: 'session_index', offset: 0 } });
    await rig.recorder.until(() => rig.recorder.replies.length === 1);
    expect(rig.recorder.reply(id)).toEqual({ id, err: { code: 'unsupported' } });
    const later = new SmokeGateway({ s4: true, uploadDelayMs: 0, outcomeDelayMs: 0 });
    later.sessionIndexSupported = false;
    const recorder = new Recorder();
    later.connect(recorder.send, 'd-0123456789abcdef', 'Pixel 9');
    expect(recorder.welcome?.features).not.toContain('session_index');
  });
});

describe('smoke gateway test overrides', () => {
  test('tightestRemaining overrides the usage feed, zero included', async () => {
    const rig = setup();
    const read = async (count: number): Promise<number | null | undefined> => {
      await rig.recorder.until(() => rig.recorder.events.length >= count);
      const value = rig.recorder.events.flatMap((e) => (e.type === 'feed' && e.value.feed === 'usage' ? [e.value] : [])).at(-1);
      return value?.usage?.tightest_remaining;
    };
    rig.send({ op: 'subscribe', feed: { feed: 'usage' } });
    expect(await read(1)).toBe(0.07);
    rig.gateway.tightestRemaining = 0;
    rig.gateway.changed('usage');
    expect(await read(2)).toBe(0);
    rig.gateway.tightestRemaining = undefined;
    rig.gateway.changed('usage');
    expect(await read(3)).toBe(0.07);
  });

  test('runningRecency sets recent_unix_ms on the rows holding that session', async () => {
    const rig = setup();
    rig.gateway.runningRecency.set('s-idle', 1234);
    rig.send({ op: 'subscribe', feed: { feed: 'running' } });
    await rig.recorder.until(() => rig.recorder.events.length >= 1);
    const value = rig.recorder.events.flatMap((e) => (e.type === 'feed' && e.value.feed === 'running' ? [e.value] : []))[0];
    const rows = value?.sessions ?? [];
    expect(rows.filter((r) => r.recent_unix_ms !== undefined).map((r) => [r.sessions, r.recent_unix_ms])).toEqual([[['s-idle'], 1234]]);
  });
});
