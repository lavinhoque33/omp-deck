// Sessions: projects with their newest sessions (empty stubs hidden, as the desktop sidebar),
// linked worktrees nested under their repository with a branch chip, search, running
// indicators, new session (per project, or in any desktop folder through the browser), a
// per-row actions sheet, and a select mode for bulk delete/copy/move/stop.

import { type ReactNode, useEffect, useMemo, useState } from 'react';
import { api } from '../../remote/index.ts';
import { feedKey } from '../client.ts';
import { useNav } from '../nav.ts';
import { age, perform, shortModel, statusLabel, succeeded } from '../ui/format.ts';
import { useCan, useClient, useClientState, useDesktopsState, useFeed, useNow } from '../ui/hooks.ts';
import { preferTerminal, readIds, usePreferences, writeIds } from '../preferences.ts';
import { BookmarkMark, ConfirmSheet, ConnectionPill, Empty, InstallHint, NativeUpdateBanner, Sheet, StaleBanner, UpdateBanner, useBookmarks, useS4 } from '../ui/kit.tsx';
import { ProgressCount } from '../ui/progress.tsx';
import { InlineProse } from '../ui/Prose.tsx';
import { doneResult } from './fleet/common.ts';
import { type RunningRow, type WorktreeLink, entryActivity, entryTitle, nestWorktrees, plural, runningRows } from './fleet/logic.ts';
import { RunningCard, type SessionPosition, needsAttention, projectLabel } from './fleet/SessionFocus.tsx';
import { ProjectPicker, SessionActionsSheet } from './fleet/SessionActions.tsx';
import '../../styles/fleet.css';
import '../../styles/focus.css';

type Explorer = 'Projects' | 'Recents' | 'Bookmarks';
const EXPLORER_KEY = 'ompdeck.sessionExplorer';

function initialExplorer(): Explorer {
  try {
    const saved = localStorage.getItem(EXPLORER_KEY);
    if (saved === 'Recents' || saved === 'Bookmarks') return saved;
  } catch {
    // Private browsing may deny storage.
  }
  return 'Projects';
}

/** Expanded project groups each hold a `sessions` feed; the oldest expansion closes past this. */
const MAX_EXPANDED = 6;
const FIRST_EXPANDED = 3;
const PAGE = 20;
/** Worktree projects whose repository is looked up at a time (one `worktrees` feed each). */
const LINK_LOOKUPS = 3;

interface Selected {
  id: string;
  title: string;
  project: string;
}

interface RowActions {
  session: string;
  title: string;
  display: string;
  bookmarked: boolean;
}

/** Worktree → repository links learnt so far (project ids are stable per desktop). */
const linkCache = new Map<string, WorktreeLink>();

/**
 * The main checkout and branch of each linked-worktree project, looked up through short-lived
 * `worktrees` subscriptions (a few at a time, each released once answered) and cached.
 */
function useWorktreeLinks(projects: readonly api.Project[]): ReadonlyMap<string, WorktreeLink> {
  const client = useClient();
  const s4 = useS4();
  const feeds = useClientState((state) => state.feeds);
  const [links, setLinks] = useState<ReadonlyMap<string, WorktreeLink>>(() => new Map(linkCache));
  const pending = projects
    .filter((project) => project.worktree && !links.has(project.id))
    .slice(0, LINK_LOOKUPS)
    .map((project) => project.id);
  const key = pending.join('\n');

  useEffect(() => {
    if (!s4 || pending.length === 0) return;
    const releases = pending.map((project) => client.follow({ feed: 'worktrees', project }));
    return () => {
      for (const release of releases) release?.();
    };
    // `key` identifies `pending`.
  }, [client, s4, key]);

  useEffect(() => {
    let next: Map<string, WorktreeLink> | null = null;
    for (const project of pending) {
      const value = feeds.get(feedKey({ feed: 'worktrees', project }));
      if (value?.feed !== 'worktrees') continue;
      const link = { primary: value.worktree?.primary ?? null, branch: value.worktree?.branch ?? null };
      linkCache.set(project, link);
      next ??= new Map(links);
      next.set(project, link);
    }
    if (next !== null) setLinks(next);
  }, [feeds, key]);
  return links;
}

export function SessionsScreen({ standalone, position }: { standalone: boolean; position: { current: SessionPosition | null } }): ReactNode {
  const client = useClient();
  const nav = useNav();
  const can = useCan();
  const s4 = useS4();
  const projectsFeed = useFeed({ feed: 'projects' }, 'projects');
  const liveFeed = useFeed({ feed: 'live' }, 'live');
  const running = useFeed(s4 ? { feed: 'running' } : null, 'running');
  const bookmarks = useBookmarks();
  const rows = useMemo(() => runningRows(liveFeed?.sessions ?? [], running?.sessions ?? []), [liveFeed, running]);
  const attention = useMemo(() => rows.filter(needsAttention), [rows]);
  const prefs = usePreferences();
  const desktop = useDesktopsState(state => state.activeId);
  const [explorer, setExplorer] = useState<Explorer>(() => prefs.explorer === 'Last used' ? initialExplorer() : prefs.explorer);
  const [showAttention, setShowAttention] = useState(false);
  const [searching, setSearching] = useState(false);
  const [menu, setMenu] = useState(false);
  useEffect(() => {
    if (!attention.length) setShowAttention(false);
  }, [attention.length]);
  const choose = (next: Explorer | 'Attention') => {
    setShowAttention(next === 'Attention');
    if (next === 'Attention') return;
    setExplorer(next);
    try {
      localStorage.setItem(EXPLORER_KEY, next);
    } catch {
      // The selection still works for this visit.
    }
  };
  const view = showAttention && attention.length ? 'Attention'
    : !s4 || (explorer === 'Bookmarks' && !bookmarks) ? 'Projects' : explorer;
  const [query, setQuery] = useState('');
  /** Most recent expansion last. null = the default (the newest projects). */
  const [expanded, setExpanded] = useState<string[] | null>(() =>
    prefs.rememberGroups ? readIds(desktop, 'groups')?.slice(-MAX_EXPANDED) ?? null : null);
  const [limits, setLimits] = useState<ReadonlyMap<string, number>>(new Map());
  const [selecting, setSelecting] = useState(false);
  const [selected, setSelected] = useState<ReadonlyMap<string, Selected>>(new Map());
  const [newOpen, setNewOpen] = useState(false);
  const [rowActions, setRowActions] = useState<RowActions | null>(null);
  const [sheet, setSheet] = useState<'delete' | 'copy' | 'move' | 'stop' | null>(null);
  const [busy, setBusy] = useState(false);

  const projects = useMemo(
    () => [...(projectsFeed?.projects ?? [])].sort((a, b) => b.modified_unix_ms - a.modified_unix_ms),
    [projectsFeed],
  );
  const links = useWorktreeLinks(projects);
  const groups = useMemo(() => nestWorktrees(projects, links), [projects, links]);
  const open = expanded ?? groups.slice(0, FIRST_EXPANDED).map((group) => group.project.id);
  const liveBySession = useMemo(() => {
    const map = new Map<string, api.LiveSession>();
    for (const live of liveFeed?.sessions ?? []) if (live.session !== null) map.set(live.session, live);
    return map;
  }, [liveFeed]);

  const toggle = (id: string) => {
    const next = open.includes(id) ? open.filter(other => other !== id) : [...open, id].slice(-MAX_EXPANDED);
    setExpanded(next);
    if (prefs.rememberGroups) writeIds(desktop, 'groups', next);
  };

  const openSession = (session: string | null, title: string, liveKey: string | null) => {
    if (liveKey && preferTerminal()) nav.push({ kind: 'terminal', liveKey, title });
    else nav.push({ kind: 'conversation', session, liveKey, title });
  };

  const newSession = async (project: api.Project) => {
    setNewOpen(false);
    const result = doneResult(await perform(client, { op: 'new_session', project: project.id }, `New session in ${project.display}`));
    if (result?.type === 'session') {
      openSession(null, project.display, result.live.key);
    }
  };

  const toggleSelected = (entry: Selected) => {
    const next = new Map(selected);
    if (next.has(entry.id)) next.delete(entry.id);
    else next.set(entry.id, entry);
    setSelected(next);
  };
  const endSelect = () => {
    setSelecting(false);
    setSelected(new Map());
    setSheet(null);
  };
  const chosen = [...selected.values()];
  const runningChosen = chosen.flatMap((entry) => {
    const live = liveBySession.get(entry.id);
    return live === undefined || live.status.state === 'exited' ? [] : [live];
  });

  const bulk = async (run: () => Promise<boolean>) => {
    setBusy(true);
    try {
      if (await run()) endSelect();
      else setSheet(null);
    } finally {
      setBusy(false);
    }
  };
  const deleteChosen = () =>
    bulk(async () =>
      succeeded(
        await perform(
          client,
          { op: 'delete_sessions', sessions: chosen.map((entry) => entry.id) },
          `Delete ${plural(chosen.length, 'session')}`,
          `Deleted ${plural(chosen.length, 'session')}.`,
        ),
      ),
    );
  const copyOrMove = (op: 'copy_session' | 'move_session', project: api.Project) =>
    bulk(async () => {
      let ok = 0;
      for (const entry of chosen) {
        const verb = op === 'copy_session' ? 'Copy' : 'Move';
        const view = await perform(client, { op, session: entry.id, project: project.id }, `${verb} “${entry.title}”`);
        if (succeeded(view)) ok++;
      }
      if (ok > 0) client.notify(`${op === 'copy_session' ? 'Copied' : 'Moved'} ${plural(ok, 'session')} to ${project.display}.`);
      return ok === chosen.length;
    });
  const stopChosen = () =>
    bulk(async () => {
      let ok = 0;
      for (const live of runningChosen) {
        if (succeeded(await perform(client, { op: 'stop', live: live.live }, `Stop “${live.title ?? live.label}”`))) ok++;
      }
      return ok === runningChosen.length;
    });

  const needle = query.trim().toLowerCase();
  // Searching also loads the newest projects' sessions, within the same feed budget.
  const searchOpen = new Set(
    needle.length === 0
      ? []
      : projects
          .filter((project) => !open.includes(project.id))
          .slice(0, Math.max(0, MAX_EXPANDED - open.length))
          .map((project) => project.id),
  );
  const openRunning = (row: RunningRow) => {
    if (row.live?.kind === 'tool') nav.push({ kind: 'terminal', liveKey: row.live.live.key, title: row.title });
    else if (row.live || row.session) openSession(row.session, row.title, row.live?.live.key ?? null);
    else nav.push({ kind: 'running' });
  };
  const runningActions = (row: RunningRow) => {
    if (row.session !== null) setRowActions({ session: row.session, title: row.title, display: row.display, bookmarked: row.live?.bookmarked === true });
    else nav.push({ kind: 'running' });
  };
  const sampleProject = projects[0]?.id ?? '';
  const canManage = can({ op: 'delete_sessions', sessions: [] });
  const canNew = can({ op: 'new_session', project: sampleProject });

  const groupProps = {
    needle,
    live: liveBySession,
    selecting,
    selected,
    canNew,
    s4,
    onSelect: toggleSelected,
    onOpen: (session: string, title: string) => {
      const live = liveBySession.get(session);
      openSession(session, title, live && live.status.state !== 'exited' ? live.live.key : null);
    },
    onActions: setRowActions,
  };

  return (
    <div className="screen sessions-home focus-home">
      <header className="top">
        <div className="line focus-tools">
          <ConnectionPill />
          <button type="button" className="icon-btn" aria-label={searching ? 'Close search' : 'Find sessions'}
            onClick={() => { setQuery(''); setSearching(!searching); }}>
            <svg width="21" height="21" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
              <path d={searching ? 'M5 5l14 14M5 19 19 5' : 'M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0M15 15l6 6'} />
            </svg>
          </button>
          <button type="button" className="icon-btn" aria-label="Session tools" aria-haspopup="dialog" onClick={() => setMenu(true)}>⋯</button>
        </div>
        <div className="line spread focus-title">
          <h2>Sessions</h2>
          {selecting ? <button type="button" className="button" onClick={endSelect}>Done</button> :
            <button type="button" className="button primary" aria-label="New session" disabled={!canNew} onClick={() => setNewOpen(true)}>＋ New</button>}
        </div>
        {searching && <input autoFocus className="input" type="search" placeholder="Search sessions" aria-label="Search sessions"
          value={query} onChange={event => setQuery(event.target.value)} />}
      </header>
      <div className="body">
        <UpdateBanner />
        <NativeUpdateBanner />
        <StaleBanner />
        <InstallHint standalone={standalone} />
        {!selecting && !searching && liveFeed && (
          <RunningCard rows={rows} position={position} onOpen={openRunning} onActions={runningActions} />
        )}
        {!selecting && (running?.truncated || liveFeed?.truncated) && <p className="muted small">Only part of the running list was sent.</p>}
        <div className="explorer-tabs" role="group" aria-label="Session views">
          <button type="button" aria-pressed={view === 'Projects'} onClick={() => choose('Projects')}>Projects</button>
          {s4 && <button type="button" aria-pressed={view === 'Recents'} onClick={() => choose('Recents')}>Recents</button>}
          {s4 && bookmarks && <button type="button" aria-pressed={view === 'Bookmarks'} onClick={() => choose('Bookmarks')}>Bookmarks</button>}
          {attention.length > 0 && !selecting && <button type="button" className="attention-tab" aria-pressed={view === 'Attention'}
            onClick={() => choose('Attention')}>Attention <span>{attention.length}</span></button>}
        </div>
        {view === 'Attention' ? (
          <RunningMatches rows={attention} needle={needle} onOpen={openRunning} onActions={runningActions} />
        ) : view !== 'Projects' ? (
          <HistoryList key={view} {...groupProps} bookmarked={view === 'Bookmarks'} />
        ) : <>
        {needle && !selecting && <RunningMatches rows={rows} needle={needle} onOpen={openRunning} onActions={runningActions} />}
        {projectsFeed === undefined ? (
          <Empty title="Loading projects…">The desktop sends its session list once connected.</Empty>
        ) : projects.length === 0 ? (
          <Empty title="No sessions yet">Start one with New session.</Empty>
        ) : (
          groups.map(({ project, children }) => (
            <section key={project.id} className="project">
              <ProjectGroup
                {...groupProps}
                project={project}
                branch={null}
                expanded={open.includes(project.id) || searchOpen.has(project.id)}
                limit={limits.get(project.id) ?? PAGE}
                onToggle={() => toggle(project.id)}
                onMore={() => setLimits(new Map(limits).set(project.id, (limits.get(project.id) ?? PAGE) + 40))}
                onNew={() => void newSession(project)}
              />
              {children.map((child) => (
                <div key={child.project.id} className="wt-nest">
                  <ProjectGroup
                    {...groupProps}
                    project={child.project}
                    branch={child.branch}
                    expanded={open.includes(child.project.id) || searchOpen.has(child.project.id)}
                    limit={limits.get(child.project.id) ?? PAGE}
                    onToggle={() => toggle(child.project.id)}
                    onMore={() => setLimits(new Map(limits).set(child.project.id, (limits.get(child.project.id) ?? PAGE) + 40))}
                    onNew={() => void newSession(child.project)}
                  />
                </div>
              ))}
            </section>
          ))
        )}
        {projectsFeed?.truncated === true && <p className="muted small">Only the newest projects are listed.</p>}
        </>}
      </div>
      {menu && (
        <Sheet title="Session tools" onClose={() => setMenu(false)}>
          <div className="option-list">
            <button type="button" className="option" onClick={() => {
              setMenu(false);
              if (selecting) endSelect();
              else { setShowAttention(false); setSelecting(true); }
            }}>{selecting ? 'Done selecting' : 'Select sessions'}</button>
            {s4 && <button type="button" className="option" onClick={() => { setMenu(false); nav.push({ kind: 'running' }); }}>Running sessions</button>}
            {s4 && <button type="button" className="option" onClick={() => { setMenu(false); nav.push({ kind: 'manager' }); }}>Session manager</button>}
          </div>
        </Sheet>
      )}
      {selecting && (
        <div className="fab bulk-bar" role="toolbar" aria-label="Selected sessions">
          <span>{selected.size} selected</span>
          <button type="button" className="button" disabled={chosen.length === 0 || !canManage} onClick={() => setSheet('copy')}>
            Copy
          </button>
          <button type="button" className="button" disabled={chosen.length === 0 || !canManage} onClick={() => setSheet('move')}>
            Move
          </button>
          <button type="button" className="button" disabled={runningChosen.length === 0} onClick={() => setSheet('stop')}>
            Stop
          </button>
          <button type="button" className="button danger" disabled={chosen.length === 0 || !canManage} onClick={() => setSheet('delete')}>
            Delete
          </button>
        </div>
      )}
      {newOpen && (
        <NewSessionSheet
          projects={projects}
          s4={s4}
          onPick={(project) => void newSession(project)}
          onBrowse={() => {
            setNewOpen(false);
            nav.push({ kind: 'browse' });
          }}
          onClose={() => setNewOpen(false)}
        />
      )}
      {rowActions !== null && (
        <SessionActionsSheet
          session={rowActions.session}
          title={rowActions.title}
          display={rowActions.display}
          bookmarked={rowActions.bookmarked}
          onClose={() => setRowActions(null)}
        />
      )}
      {sheet === 'delete' && (
        <ConfirmSheet
          title={`Delete ${plural(chosen.length, 'session')}?`}
          message="This permanently removes their local history on the desktop. This action cannot be undone."
          facts={[
            ['Sessions', chosen.length],
            ...chosen.slice(0, 4).map((entry, index) => [`#${index + 1}`, entry.title] as const),
            ...(chosen.length > 4 ? [['More', `${chosen.length - 4} others`] as const] : []),
            ...(runningChosen.length > 0 ? [['Running', `${runningChosen.length} (stopped first)`] as const] : []),
          ]}
          confirm="Delete"
          busy={busy}
          onConfirm={() => void deleteChosen()}
          onCancel={() => setSheet(null)}
        />
      )}
      {sheet === 'stop' && (
        <ConfirmSheet
          title={`Stop ${plural(runningChosen.length, 'running session')}?`}
          message="omp is asked to exit in each selected session; unsaved work in progress ends. Other sessions keep running."
          facts={runningChosen.slice(0, 5).map((live, index) => [`#${index + 1}`, live.title ?? live.label] as const)}
          confirm="Stop"
          busy={busy}
          onConfirm={() => void stopChosen()}
          onCancel={() => setSheet(null)}
        />
      )}
      {(sheet === 'copy' || sheet === 'move') && (
        <ProjectPicker
          title={`${sheet === 'copy' ? 'Copy' : 'Move'} ${plural(chosen.length, 'session')} to…`}
          projects={projects}
          busy={busy}
          onPick={(project) => void copyOrMove(sheet === 'copy' ? 'copy_session' : 'move_session', project)}
          onClose={() => setSheet(null)}
        />
      )}
    </div>
  );
}

function RunningMatches({ rows, needle, onOpen, onActions }: {
  rows: readonly RunningRow[];
  needle: string;
  onOpen: (row: RunningRow) => void;
  onActions: (row: RunningRow) => void;
}): ReactNode {
  const visible = needle ? rows.filter(row => [row.title, row.display, row.session, row.live?.model, row.key]
    .some(value => value?.toLowerCase().includes(needle))) : rows;
  return (
    <div className="focus-list">
      {visible.map(row => (
        <div key={row.key} className="session row-with-actions">
          <button type="button" className="row-main" onClick={() => onOpen(row)}>
            <Indicator live={row.live} processActivity={row.activity ?? 'unknown'} />
            <span className="copy">
              <b>{row.live?.bookmarked && <BookmarkMark />}{row.title}</b>
              <small>{projectLabel(row.display)}{row.live?.model && ` · ${shortModel(row.live.model)}`}</small>
            </span>
            <ProgressCount progress={row.live?.progress} />
          </button>
          <button type="button" className="row-btn more-btn" aria-label={`Actions for ${row.title}`} onClick={() => onActions(row)}>⋯</button>
        </div>
      ))}
      {!visible.length && <p className="muted">No matching running sessions.</p>}
    </div>
  );
}

interface RowProps {
  selecting: boolean;
  selected: ReadonlyMap<string, Selected>;
  onSelect: (entry: Selected) => void;
  onOpen: (session: string, title: string) => void;
  onActions: (row: RowActions) => void;
}

function HistoryList({ bookmarked, needle, live, ...props }: RowProps & {
  bookmarked: boolean;
  needle: string;
  live: ReadonlyMap<string, api.LiveSession>;
}): ReactNode {
  const inventory = useFeed({ feed: 'inventory', limit: api.MAX_INVENTORY_LIMIT }, 'inventory');
  const { order } = usePreferences();
  const now = useNow();
  const [limit, setLimit] = useState(PAGE);
  const rows = useMemo(() => inventory?.entries.filter(entry =>
    !entry.stub && (!bookmarked || entry.bookmarked) && (!needle ||
      [entry.title, entry.first_prompt, entry.display, entry.stats?.model, live.get(entry.id)?.model]
        .some(value => value?.toLowerCase().includes(needle)))
  ).sort((a, b) => order === 'Title' ? entryTitle(a).localeCompare(entryTitle(b))
    : order === 'Oldest first' ? entryActivity(a) - entryActivity(b) : entryActivity(b) - entryActivity(a)),
    [inventory, bookmarked, needle, live, order]);
  if (!inventory || !rows) return <Empty title="Loading sessions…" />;
  return (
    <div className="focus-list">
      {rows.slice(0, limit).map(entry => (
        <SessionRow key={entry.id} {...props} session={entry} project={entry.project} display={entry.display}
          running={live.get(entry.id) ?? null} ageLabel={age(entryActivity(entry), now)} showProject />
      ))}
      {rows.length === 0 && <Empty title={needle ? 'No matches' : bookmarked ? 'No bookmarks yet' : 'No recent sessions'}>
        {bookmarked && !needle ? 'Open a session’s actions and choose Bookmark.' : 'Try another search or project.'}
      </Empty>}
      {rows.length > limit && <button type="button" className="more-row" onClick={() => setLimit(limit + PAGE)}>Show more ({rows.length - limit} older)</button>}
      {(inventory.truncated || inventory.entries.length < inventory.total) &&
        <p className="muted small">Showing matches in {inventory.entries.length} of {inventory.total} sessions. Browse Projects for older sessions.</p>}
    </div>
  );
}

function SessionRow({ session, project, display, running, ageLabel, showProject, selecting, selected, onSelect, onOpen, onActions }: RowProps & {
  session: api.SessionSummary;
  project: string;
  display: string;
  running: api.LiveSession | null;
  ageLabel: string;
  showProject?: boolean;
}): ReactNode {
  const title = entryTitle(session);
  const isSelected = selected.has(session.id);
  return (
    <div className={`session row-with-actions${running?.status.state === 'attention' ? ' attention' : ''}${running?.busy ? ' active' : ''}${isSelected ? ' selected' : ''}`}>
      <button type="button" className="row-main" aria-pressed={selecting ? isSelected : undefined}
        onClick={() => selecting ? onSelect({ id: session.id, title, project }) : onOpen(session.id, title)}>
        {selecting ? <span className="check">{isSelected ? '✓' : ''}</span> : <Indicator live={running} />}
        <span className="copy">
          <b>{session.bookmarked && <BookmarkMark />}{title}</b>
          <small>{showProject ? `${projectLabel(display)} · ${running ? statusLabel(running) : 'Saved'}`
            : running ? `${statusLabel(running)} · ${shortModel(running.model)}` :
              session.first_prompt ? <InlineProse text={session.first_prompt} /> : 'Not running'}</small>
        </span>
        <ProgressCount progress={running?.progress} />
        <span className="age">{ageLabel}</span>
      </button>
      {!selecting && <button type="button" className="row-btn more-btn" aria-label={`Actions for ${title}`}
        onClick={() => onActions({ session: session.id, title, display, bookmarked: !!session.bookmarked })}>⋯</button>}
    </div>
  );
}

function ProjectGroup({
  project,
  branch,
  expanded,
  limit,
  needle,
  live,
  selecting,
  selected,
  canNew,
  s4,
  onToggle,
  onMore,
  onNew,
  onSelect,
  onOpen,
  onActions,
}: RowProps & {
  project: api.Project;
  /** Set for a linked worktree nested under its repository. */
  branch: string | null;
  expanded: boolean;
  limit: number;
  needle: string;
  live: ReadonlyMap<string, api.LiveSession>;
  canNew: boolean;
  s4: boolean;
  onToggle: () => void;
  onMore: () => void;
  onNew: () => void;
}): ReactNode {
  const nav = useNav();
  const now = useNow();
  const feed = useFeed(expanded ? { feed: 'sessions', project: project.id, limit } : null, 'sessions');
  const { order } = usePreferences();
  const projectMatches = needle.length === 0 || project.display.toLowerCase().includes(needle) || (branch ?? '').toLowerCase().includes(needle);
  const all = feed?.sessions ?? [];
  const stubs = all.filter((session) => session.stub === true).length;
  const sessions = all.filter(
    (session) =>
      session.stub !== true &&
      (projectMatches ||
        (session.title ?? '').toLowerCase().includes(needle) ||
        (session.first_prompt ?? '').toLowerCase().includes(needle)),
  );
  if (order === 'Title') sessions.sort((a, b) => entryTitle(a).localeCompare(entryTitle(b)));
  else if (order === 'Oldest first') sessions.sort((a, b) => a.modified_unix_ms - b.modified_unix_ms);
  if (needle.length > 0 && !projectMatches && sessions.length === 0) return null;
  const nested = branch !== null || project.worktree;
  return (
    <>
      <div className={`project-title${nested ? ' wt-title' : ''}`}>
        <button type="button" className="name" onClick={onToggle} aria-expanded={expanded} title={project.display}>
          <span aria-hidden="true">{expanded ? '⌄' : '›'} </span>
          {branch !== null ? <span className="chip accent branch-chip">⎇ {branch}</span> : (
            <span className="project-path"><bdi>{project.display}</bdi></span>
          )}
          {branch === null && project.worktree && <span className="chip accent small"> worktree</span>}
        </button>
        {s4 && (
          <button
            type="button"
            className="row-btn"
            onClick={() => nav.push({ kind: 'worktrees', project: project.id, display: project.display })}
            aria-label={`Worktrees of ${project.display}`}
            title="Worktrees"
          >
            ⎇
          </button>
        )}
        <button type="button" className="row-btn" disabled={!canNew} onClick={onNew} aria-label={`New session in ${project.display}`} title="New session">
          +
        </button>
        <span className="count">{project.session_count}</span>
      </div>
      {expanded &&
        (feed === undefined ? (
          <p className="muted small">Loading…</p>
        ) : (
          <>
            {sessions.length > 0 && <div className="project-rows">
              {sessions.map(session => (
                <SessionRow key={session.id} session={session} project={project.id} display={project.display}
                  running={live.get(session.id) ?? null} ageLabel={age(session.modified_unix_ms, now)}
                  selecting={selecting} selected={selected} onSelect={onSelect} onOpen={onOpen} onActions={onActions} />
              ))}
            </div>}
            {sessions.length === 0 && needle.length === 0 && (
              <p className="muted small">{stubs > 0 ? `Only ${plural(stubs, 'empty stub')} (hidden).` : 'No sessions.'}</p>
            )}
            {feed.total > all.length && needle.length === 0 && (
              <button type="button" className="more-row" onClick={onMore}>
                Show more ({feed.total - all.length} older)
              </button>
            )}
          </>
        ))}
    </>
  );
}

function Indicator({ live, processActivity }: { live: api.LiveSession | null; processActivity?: api.Activity }): ReactNode {
  const state = live?.status.state ?? processActivity;
  let status: ReactNode;
  if (state === undefined) status = <span className="dot idle" aria-label="Not running" />;
  else if (state === 'attention') status = <span className="warn" aria-label="Needs input">⚠</span>;
  else if (live?.busy || state === 'busy') status = <span className="busy" aria-label="Working" />;
  else if (state === 'exited') status = <span className="dot off" aria-label="Exited" />;
  else status = <span className="dot" aria-label="Running" />;
  return <span className="session-indicator">{status}</span>;
}

function NewSessionSheet({
  projects,
  s4,
  onPick,
  onBrowse,
  onClose,
}: {
  projects: readonly api.Project[];
  s4: boolean;
  onPick: (project: api.Project) => void;
  onBrowse: () => void;
  onClose: () => void;
}): ReactNode {
  const [filter, setFilter] = useState('');
  const needle = filter.trim().toLowerCase();
  return (
    <Sheet title="New session in…" icon="+" onClose={onClose}>
      {s4 && (
        <button type="button" className="option browse-option" onClick={onBrowse}>
          <span className="grow">
            ▣ Browse desktop folders…
            <small>Any folder on the desktop, not just existing projects</small>
          </span>
          <span className="muted">›</span>
        </button>
      )}
      <input className="input" placeholder="Filter projects" value={filter} onChange={(event) => setFilter(event.target.value)} style={{ margin: '10px 0' }} />
      <div className="option-list">
        {projects
          .filter((project) => needle.length === 0 || project.display.toLowerCase().includes(needle))
          .map((project) => (
            <button key={project.id} type="button" className="option" onClick={() => onPick(project)}>
              <span className="grow">
                {project.display}
                <small>
                  {plural(project.session_count, 'session')}
                  {project.worktree ? ' · worktree' : ''}
                </small>
              </span>
              <span className="muted">›</span>
            </button>
          ))}
      </div>
    </Sheet>
  );
}
