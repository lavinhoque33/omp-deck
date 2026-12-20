import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { api } from '../../remote/index.ts';
import { feedKey } from '../client.ts';
import { SETTINGS_SECTIONS, TABS, useNav, type Screen } from '../nav.ts';
import { readIds, usePreferences, writeIds } from '../preferences.ts';
import { destination, scopes, search, settingKeywords, settingTitles, type Command, type ConversationCommands, type Scope, type SearchItem } from '../quick.ts';
import { entryTitle, lastPart } from '../screens/fleet/logic.ts';
import { useRunningRows } from '../screens/fleet/sessionIndex.ts';
import { SettingIcon } from '../screens/settings/common.tsx';
import { useAdminSupport } from '../screens/settings/Admin.tsx';
import { useWorkspaceSupport } from '../screens/settings/Workspace.tsx';
import { statusLabel } from './format.ts';
import { useCan, useClient, useClientState, useDesktopsState, useFeed, useNativeUpdate, useOnline } from './hooks.ts';
import { useS4 } from './kit.tsx';
import { InlineProse } from './Prose.tsx';
import '../../styles/quick.css';

const icons = { Sessions: 'conversation', Projects: 'folder', Agents: 'layers', Actions: 'navigation', Settings: 'omp' } as const;
const PAGE = 25;

/** A transient history entry lets browser and phone Back dismiss Find without losing the covered screen. */
export function QuickButton({ main, conversation }: { main?: boolean; conversation?: ConversationCommands }) {
  const [scope, setScope] = useState<Scope | null>(null);
  const drawer = usePreferences().quickAccess === 'Left drawer';
  function launch(next: Scope) {
    if (document.querySelector('dialog[open], .sheet')) return;
    history.pushState({ ...history.state, quick: true, base: undefined }, '');
    setScope(next);
  }
  useEffect(() => {
    const keyboard = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.repeat || event.isComposing || !event.shiftKey || !(event.ctrlKey || event.metaKey) || event.altKey) return;
      const key = event.key.toLowerCase();
      if ((key !== 'k' && key !== 'e') || document.querySelector('dialog[open], .sheet')) return;
      if (event.target instanceof Element && event.target.closest('.xterm, .term-input')) return;
      event.preventDefault();
      launch(key === 'e' ? 'Sessions' : 'Actions');
    };
    const popped = () => setScope(null);
    window.addEventListener('keydown', keyboard);
    window.addEventListener('popstate', popped);
    return () => {
      window.removeEventListener('keydown', keyboard);
      window.removeEventListener('popstate', popped);
    };
  }, []);
  const icon = <SettingIcon name={drawer ? 'layers' : 'search'} size={main ? 21 : 17} />;
  return <>
    <button type="button" className="quick-trigger" aria-label="Find" title="Find sessions and commands" aria-haspopup="dialog" onClick={() => launch('All')}>
      {main ? <><i aria-hidden="true">{icon}</i>Find</> : icon}
    </button>
    {scope && createPortal(<Finder initial={scope} drawer={drawer && scope === 'All'} conversation={conversation} close={() => setScope(null)} />, document.body)}
  </>;
}

// Look up agents only for an actual search, in bounded batches. Already followed feeds are live;
// refresh cached, inactive snapshots once, not for each keystroke.
function useAgentSearch(enabled: boolean, sessions: readonly api.LiveSession[]) {
  const client = useClient();
  const online = useOnline();
  const feeds = useClientState(state => enabled ? state.feeds : null);
  const before = useMemo(() => {
    if (!enabled || !online) return null;
    // Keep only inactive agent snapshots, not the entire feed cache.
    const stale = new Map<string, api.FeedValue>();
    for (const [key, value] of client.getState().feeds) {
      if (value.feed === 'agents' && !client.following({ feed: 'agents', session: value.session })) stale.set(key, value);
    }
    return stale;
  }, [enabled, online, client]);
  const ids = useMemo(() => enabled ? [...new Set(sessions.flatMap(s => s.session && s.kind === 'session' && s.status.state !== 'exited' ? [s.session] : []))] : [], [sessions, enabled]);
  const pending: string[] = [];
  const groups = [];
  for (const session of ids) {
    const feed = { feed: 'agents', session } as const;
    const key = feedKey(feed);
    const value = feeds?.get(key);
    if (value?.feed === 'agents') groups.push(value);
    if (before && pending.length < 2 && (!value || before.get(key) === value)) pending.push(session);
  }
  return { groups, pending };
}

function AgentLookup({ session }: { session: string }) {
  useFeed({ feed: 'agents', session }, 'agents');
  return null;
}

const empty: api.LiveSession[] = [];
function Finder({ initial, drawer, conversation, close }: {
  initial: Scope; drawer: boolean; conversation?: ConversationCommands; close: () => void;
}) {
  const nav = useNav();
  const desktop = useDesktopsState(state => state.activeId);
  const name = useClientState(state => state.pairing?.gateway);
  const prefs = usePreferences();
  const [recent, setRecent] = useState(() => prefs.rememberRecent ? readIds(desktop, 'recent') ?? [] : []);
  const [query, setQuery] = useState('');
  const [scope, setScope] = useState(initial);
  const [limit, setLimit] = useState(PAGE);
  const [project, setProject] = useState<api.Project | null>(null);
  const [active, setActive] = useState('');
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const s4 = useS4();
  const team = useClientState(state => state.welcome?.features.includes(api.FEATURE_TEAM));
  const recovery = useClientState(state => state.welcome?.features.includes(api.FEATURE_RECOVERY));
  const online = useOnline();
  const can = useCan();
  const workspace = useWorkspaceSupport();
  const admin = useAdminSupport();
  const native = useNativeUpdate();
  const live = useFeed({ feed: 'live' }, 'live');
  const sessions = live?.sessions ?? empty;
  const { rows: running } = useRunningRows(live?.sessions);
  const projects = useFeed({ feed: 'projects' }, 'projects');
  const inventory = useFeed(s4 && !project ? { feed: 'inventory', limit: api.MAX_INVENTORY_LIMIT } : null, 'inventory');
  const folder = useFeed(project && { feed: 'sessions', project: project.id, limit: api.MAX_SESSIONS_LIMIT }, 'sessions');
  const { groups: agents, pending } = useAgentSearch(s4 && !project && (scope === 'Agents' || (scope === 'All' && !!query.trim())), sessions);
  const home = scope === 'All' && !query.trim() && !project;
  useLayoutEffect(() => {
    const panel = dialog.current!;
    panel.showModal();
    if (!drawer) input.current?.focus();
    return () => panel.close();
  }, [drawer]);
  useLayoutEffect(() => {
    list.current?.scrollTo(0, 0);
    setActive('');
    setLimit(PAGE);
  }, [query, scope, project]);
  const dismiss = () => history.back();
  function push(screen: Screen) {
    close();
    if (screen.kind === 'conversation' && conversation) nav.replace(screen);
    else nav.push(screen);
  }
  const items: SearchItem[] = [];
  const add = (screen: Screen, title: string, detail: string, keywords = '', category: SearchItem['scope'] = 'Actions') => {
    items.push({ id: destination(screen) ?? JSON.stringify(screen), scope: category, title, detail, keywords, run: () => push(screen) });
  };
  const command = (id: Command, title: string, keywords = '') => {
    if (conversation) items.push({ id, title, keywords, scope: 'Actions', inPlace: true, detail: 'This conversation', run: () => { dismiss(); conversation.open(id); } });
  };
  const context = conversation?.live;
  if (!project && conversation) {
    command('actions', 'Session actions');
    command('meter', 'Context usage', 'tokens cost');
    if (context && context.status.state !== 'exited') {
      command('model', 'Model and effort', 'thinking switch');
      if (can({ op: 'action', live: context.live, action: { type: 'plan' } })) {
        command('compact', 'Compact context', 'summary');
        command('handoff', 'Hand off', 'handoff');
        command('rename', 'Rename session', 'auto name');
      }
      add({ kind: 'terminal', liveKey: context.live.key, title: context.title ?? context.label }, 'Open terminal', context.display);
    }
    if (conversation.session && s4) add({ kind: 'tree', session: conversation.session, title: context?.title ?? 'Session' }, 'Session tree', 'This conversation', 'fork branch');
    if (conversation.session && s4 && recovery) add({ kind: 'checkpoints', session: conversation.session, title: context?.title ?? 'Session' }, 'Checkpoints', 'This conversation', 'rollback restore files undo');
  }
  if (!project) {
    for (const tab of TABS) items.push({ id: tab, scope: 'Actions', title: tab.charAt(0).toUpperCase() + tab.slice(1), detail: 'Main tab',
      run: () => { close(); nav.setTab(tab); } });
    if (s4) {
      if (team) add({ kind: 'orchestration' }, 'Orchestration', 'Child sessions and plans', 'fan out agents results conflicts dependencies');
      add({ kind: 'manager' }, 'Session manager', 'Browse saved sessions', 'inventory bookmarks');
      add({ kind: 'running' }, 'Running sessions', 'Processes and memory', 'ram');
      add({ kind: 'browse' }, 'Desktop folders', 'Start a new session', 'browse');
    }
    for (const section of SETTINGS_SECTIONS) {
      if (!team && section === 'task-agents') continue;
      if (!recovery && section === 'accounts') continue;
      if (!s4 && !['appearance', 'conversation', 'terminal', 'navigation', 'desktops', 'connection'].includes(section) && !(section === 'updates' && native)) continue;
      if ((!workspace && (section === 'capabilities' || section === 'memory')) || (!admin && section === 'storage')) continue;
      add({ kind: 'settings', section }, settingTitles[section], 'Settings', settingKeywords[section], 'Settings');
    }
  }
  const known = new Map<string, string>();
  for (const { live: entry } of running) {
    if (!entry || (project && entry.project !== project.id)) continue;
    const title = entry.title ?? entry.label;
    if (entry.session && known.has(entry.session)) continue;
    if (entry.session) known.set(entry.session, title);
    const screen: Screen = entry.kind === 'tool' ? { kind: 'terminal', liveKey: entry.live.key, title }
      : { kind: 'conversation', liveKey: entry.live.key, session: entry.session, title };
    add(screen, title, `${statusLabel(entry)} · ${lastPart(entry.display)}`, `${entry.display} ${entry.model ?? ''}`, 'Sessions');
  }
  for (const entry of (project ? folder?.sessions : inventory?.entries) ?? []) {
    if (entry.stub || known.has(entry.id)) continue;
    const title = entryTitle(entry);
    known.set(entry.id, title);
    const display = 'display' in entry ? String(entry.display) : project?.display ?? '';
    add({ kind: 'conversation', session: entry.id, liveKey: null, title }, title, `Saved · ${lastPart(display)}`, `${display} ${entry.first_prompt ?? ''}`, 'Sessions');
  }
  for (const group of agents) {
    const parent = known.get(group.session);
    if (!parent) continue;
    for (const agent of group.agents) add({ kind: 'subagent', session: group.session, agent: agent.id }, agent.label || agent.id,
      `${agent.id} · ${parent}`, `${agent.agent ?? ''} ${agent.model ?? ''} ${agent.status}`, 'Agents');
  }
  if (home && s4) for (const id of recent) {
    if (recovery && id.startsWith('checkpoints:')) {
      const session = id.slice('checkpoints:'.length);
      const title = known.get(session);
      if (title && session !== conversation?.session) add({ kind: 'checkpoints', session, title }, 'Checkpoints', title);
    }
    if (!id.startsWith('tree:') || id === `tree:${conversation?.session}`) continue;
    const session = id.slice(5);
    const title = known.get(session);
    if (title) add({ kind: 'tree', session, title }, 'Session tree', title);
  }
  for (const p of project ? [project] : projects?.projects ?? []) {
    if (!project) items.push({ id: `project:${p.id}`, title: lastPart(p.display), scope: 'Projects', detail: p.display,
      run: () => { setProject(p); setQuery(''); setScope('All'); } });
    const actions = project || scope === 'Actions' || (scope === 'All' && query.trim()) || context?.project === p.id;
    if (actions || recent.includes(`changes:${p.id}`)) add({ kind: 'changes', project: p.id, display: p.display }, 'Changes', p.display, 'git diff review');
    if (s4 && (actions || recent.includes(`worktrees:${p.id}`))) add({ kind: 'worktrees', project: p.id, display: p.display }, 'Worktrees', p.display, recovery ? 'git switch branch checkout' : 'git branches');
  }
  const found = search(items, scope, query);
  if (project && !query.trim()) found.sort((a, b) => Number(b.scope === 'Actions') - Number(a.scope === 'Actions'));
  const recentRows = home ? recent.flatMap(id => found.find(item => item.id === id) ?? []) : [];
  const sections: [string, SearchItem[]][] = home ? [
    ['Recent', recentRows],
    ['Quick switch', found.filter(item => item.scope === 'Sessions' && !recentRows.includes(item)).slice(0, drawer ? 3 : 5)],
    ['Shortcuts', found.filter(item => item.scope === 'Actions' && !recentRows.includes(item))],
  ] : [[project?.display ?? (scope === 'All' ? 'Results' : scope), found.slice(0, limit)]];
  const rows = sections.flatMap(([, entries]) => entries);
  const current = rows.findIndex(item => item.id === active);
  function choose(item: SearchItem) {
    if (conversation?.hasUploads && !item.inPlace) return;
    item.run();
  }
  return <dialog ref={dialog} className={`quick${drawer ? ' drawer' : ''}`} aria-label="Quick access"
    onCancel={event => { event.preventDefault(); dismiss(); }} onClick={event => { if (event.target === dialog.current) dismiss(); }}>
    {pending.map(session => <AgentLookup key={session} session={session} />)}
    <div className="quick-pane">
      <header>
        <div className="line"><SettingIcon name="desktops" /><span className="grow">{name}</span>
          {!online && <span>Offline</span>}<button type="button" aria-label="Close" onClick={dismiss}><SettingIcon name="close" /></button></div>
        <div className="line quick-field"><SettingIcon name="search" />
          <input ref={input} className="grow" type="search" aria-label="Search everywhere" autoComplete="off" placeholder={project ? 'Search this project' : 'Find sessions, actions…'} value={query}
            onChange={event => setQuery(event.target.value)} onKeyDown={event => {
              if (event.nativeEvent.isComposing || !rows.length) return;
              if (event.key === 'Enter') { event.preventDefault(); choose(rows[Math.max(0, current)]); }
              if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
                event.preventDefault();
                const next = event.key === 'ArrowDown' ? (current + 1) % rows.length : current <= 0 ? rows.length - 1 : current - 1;
                setActive(rows[next].id);
                list.current?.querySelectorAll('.quick-row')[next]?.scrollIntoView({ block: 'nearest' });
              }
            }} />
        </div>
        {project ? <button type="button" className="line" onClick={() => { setProject(null); setScope('Projects'); setQuery(''); }}><SettingIcon name="back" /> Projects</button>
          : <div className="quick-scopes" role="group" aria-label="Search category">{scopes.map(value => (s4 || value !== 'Agents') &&
            <button type="button" key={value} aria-pressed={scope === value} onClick={() => setScope(value)}>{value}</button>)}</div>}
        {conversation?.hasUploads && <p role="status">Send or remove attached files before switching sessions.</p>}
      </header>
      <div className="quick-list" ref={list}>
        {sections.map(([label, entries]) => entries.length > 0 && <section key={label}>
          <div className="line spread"><h3>{label}</h3>{label === 'Recent' && <button type="button" onClick={() => { writeIds(desktop, 'recent', null); setRecent([]); }}>Clear recent</button>}</div>
          {entries.map(item => <button type="button" key={item.id} className="quick-row" data-active={item.id === active} disabled={conversation?.hasUploads && !item.inPlace} onClick={() => choose(item)}>
            <i><SettingIcon name={icons[item.scope]} size={18} /></i><span className="grow">
              <b>{item.scope === 'Agents' ? <InlineProse text={item.title} /> : item.title}</b><small>{item.detail}</small>
            </span><SettingIcon name="next" size={15} />
          </button>)}
        </section>)}
        {!rows.length && <p role="status">{pending.length ? 'Searching agents…' : online && (project ? !folder : !live) ? 'Loading sessions…' : 'No matching results'}</p>}
        {!home && found.length > limit && <button type="button" className="button block" onClick={() => setLimit(limit + PAGE)}>Show more · {found.length - limit}</button>}
        {(project ? folder?.truncated || (folder && folder.sessions.length < folder.total) : inventory?.truncated || (inventory && inventory.entries.length < inventory.total) || projects?.truncated || agents.some(a => a.truncated)) && <p>Only part of the desktop list is available. Open a project to narrow your search.</p>}
      </div>
    </div>
  </dialog>;
}
