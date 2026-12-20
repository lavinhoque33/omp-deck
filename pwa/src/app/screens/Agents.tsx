import { type ReactNode, useEffect, useMemo, useState } from 'react';
import { api } from '../../remote/index.ts';
import { feedKey } from '../client.ts';
import { usePreferences } from '../preferences.ts';
import { InlineProse } from '../ui/Prose.tsx';
import { useNav } from '../nav.ts';
import { subagentIds } from '../transcript/adapter.ts';
import { dollars, shortModel, tokens } from '../ui/format.ts';
import { useClient, useClientState, useFeed, useTranscript } from '../ui/hooks.ts';
import { ConnectionPill, Empty, Sheet, StaleBanner, useS4 } from '../ui/kit.tsx';
import { AgentInspector, type AgentDrafts } from './fleet/AgentInspector.tsx';
import { AgentParent, ParentDetails, ParentModel, type ParentSession } from './fleet/AgentParent.tsx';
import { type SessionPosition, useSessionPager } from './fleet/SessionFocus.tsx';
import { runningRows } from './fleet/logic.ts';
import '../../styles/focus.css';
import '../../styles/agents.css';

const FILTERS = { total: 'All', running: 'Running', failed: 'Failed', done: 'Completed' } as const;
type Filter = keyof typeof FILTERS;
const VIEW_KEY = 'ompdeck.agentsView';
// Leave room for live, inbox, card summaries and a bounded background search.
const MAX_OPEN = 6;
const SEARCH_BATCH = 3;
const EMPTY: readonly api.AgentView[] = [];

function initialFleet(): boolean {
  try { return localStorage.getItem(VIEW_KEY) === 'all'; } catch { return false; }
}

function category(agent: api.AgentView): Exclude<Filter, 'total'> {
  if (agent.status === 'running') return 'running';
  if (agent.status === 'done' || agent.status === 'parked') return 'done';
  return 'failed';
}

function counts(agents: readonly api.AgentView[]): api.AgentCounts {
  const result = { total: agents.length, running: 0, done: 0, failed: 0 };
  for (const agent of agents) result[category(agent)]++;
  return result;
}

function matches(agent: api.AgentView, terms: string[]): boolean {
  if (!terms.length) return true;
  const task = `${agent.label} ${agent.id} ${agent.agent ?? ''}`.toLowerCase();
  return terms.every(term => task.includes(term));
}

// Keep descendants beside their parent even when a running sibling takes priority.
function hierarchy(agents: readonly api.AgentView[]): api.AgentView[] {
  const children = new Map<string, api.AgentView[]>();
  const ids = new Set(agents.map(agent => agent.id));
  const roots: api.AgentView[] = [];
  for (const agent of agents) {
    if (!agent.parent || !ids.has(agent.parent)) roots.push(agent);
    else {
      const group = children.get(agent.parent);
      if (group) group.push(agent);
      else children.set(agent.parent, [agent]);
    }
  }
  const result: api.AgentView[] = [];
  // Push in reverse display order. A deep delegation chain must not exhaust the JS stack.
  const stack: api.AgentView[] = [];
  const push = (siblings: api.AgentView[]) => {
    for (const running of [false, true]) {
      for (let i = siblings.length - 1; i >= 0; i--) {
        if ((siblings[i].status === 'running') === running) stack.push(siblings[i]);
      }
    }
  };
  push(roots);
  while (stack.length) {
    const agent = stack.pop()!;
    result.push(agent);
    const nested = children.get(agent.id);
    if (nested) push(nested);
  }
  return result;
}

type Panel = { key: string; agent?: string; created?: number | null };

// A keyed subscription lets one search batch roll over without reconnecting the live groups.
function AgentFeed({ session }: { session: string }): null {
  useFeed({ feed: 'agents', session }, 'agents');
  return null;
}

export function AgentsScreen({ position, drafts }: {
  position: { current: SessionPosition | null };
  drafts: AgentDrafts;
}): ReactNode {
  const client = useClient();
  const nav = useNav();
  const s4 = useS4();
  const live = useFeed({ feed: 'live' }, 'live');
  const running = useFeed(s4 ? { feed: 'running' } : null, 'running');
  const team = useClientState(state => state.welcome?.features.includes(api.FEATURE_TEAM));
  const online = useClientState(state => state.conn.phase === 'online');
  const epoch = useClientState(state => state.welcome?.epoch);
  const feeds = useClientState(state => state.feeds);
  const prefs = usePreferences();
  const [fleet, setFleet] = useState(() => prefs.agents === 'Last used' ? initialFleet() : prefs.agents === 'All sessions');
  const [filter, setFilter] = useState<Filter>(() => (Object.keys(FILTERS) as Filter[]).find(key => FILTERS[key] === prefs.agentFilter) ?? 'total');
  const [search, setSearch] = useState<string | null>(null);
  const searching = fleet && !!search?.trim();
  // Inactive feeds are cached, but not current. Refresh them once per search, not per keystroke.
  const beforeSearch = useMemo(() => searching ? client.getState().feeds : null, [client, searching, online]);
  const [panel, setPanel] = useState<Panel | null>(null);
  const [settings, setSettings] = useState(false);
  const [opened, setOpened] = useState<string[] | null>(null);
  const terms = useMemo(() => search?.trim().toLowerCase().split(/\s+/).filter(Boolean) ?? [], [search]);
  useEffect(() => {
    if (online) client.loadModels().catch(() => undefined);
  }, [client, online]);
  const sessions = useMemo(() => runningRows(live?.sessions ?? [], running?.sessions ?? [])
    .map(row => row.live).filter((entry): entry is api.LiveSession & { session: string } =>
      entry?.kind === 'session' && entry.session !== null), [live, running]);
  const ids = useMemo(() => [...new Set(sessions.map(entry => entry.session))].sort(), [sessions]);
  const cards = useFeed(ids.length ? { feed: 'cards', sessions: ids.slice(0, api.MAX_CARDS) } : null, 'cards');
  const parents = useMemo(() => {
    const byId = new Map(cards?.cards.map(card => [card.session, card]));
    return sessions.map(entry => ({
      key: JSON.stringify([epoch, entry.live.key, entry.live.generation, entry.session]),
      session: entry.session, live: entry, card: byId.get(entry.session),
    }));
  }, [sessions, cards, epoch]);
  const openChat = ({ session, live }: ParentSession) => nav.push({ kind: 'conversation', session, liveKey: live.live.key, title: live.title ?? live.label });
  const { row, gestures, content, pager, select } = useSessionPager(parents, position, openChat, !!live && (!s4 || !!running));
  const open = opened ?? parents.slice(0, 2).map(parent => parent.key);
  const extraCard = useFeed(!fleet && row && ids.length > api.MAX_CARDS && !row.card
    ? { feed: 'cards', sessions: [row.session] } : null, 'cards');
  const toggle = (key: string) => setOpened(open.includes(key) ? open.filter(id => id !== key) : [...open, key].slice(-MAX_OPEN));
  const changeView = (all: boolean) => {
    setFleet(all);
    setSettings(false);
    try { localStorage.setItem(VIEW_KEY, all ? 'all' : 'session'); } catch { /* Storage is optional. */ }
  };
  const current = extraCard?.cards[0] ? { ...row, card: extraCard.cards[0] } : row;
  const scope = fleet ? parents : current ? [current] : [];
  const groups = scope.map(parent => {
    const feed = feeds.get(feedKey({ feed: 'agents', session: parent.session }));
    const data = feed?.feed === 'agents' ? feed : undefined;
    const expanded = !fleet || open.includes(parent.key) || panel?.key === parent.key;
    const agents = data?.agents ?? EMPTY;
    const summary = data && !data.truncated && expanded ? counts(agents) : parent.card?.agents;
    return { parent, data, agents, expanded, summary };
  });
  const following = new Set<string>();
  if (s4) {
    let remaining = SEARCH_BATCH;
    for (const { expanded, parent, data } of groups) {
      if (expanded) following.add(parent.session);
      else if (beforeSearch && remaining > 0 && (!data || data === beforeSearch.get(feedKey({ feed: 'agents', session: parent.session })))) {
        following.add(parent.session);
        remaining--;
      }
    }
  }
  const totals = { total: 0, running: 0, failed: 0, done: 0 };
  for (const { summary } of groups) {
    if (summary) for (const key of Object.keys(FILTERS) as Filter[]) totals[key] += summary[key];
  }
  const selected = groups.find(group => group.parent.key === panel?.key);
  const inspected = selected?.agents.find(agent => agent.id === panel?.agent && agent.created_unix_ms === panel?.created);
  useEffect(() => {
    if (panel && (!selected || (panel.agent && !inspected))) setPanel(null);
  }, [panel, selected?.parent.key, inspected]);
  const visible = groups.filter(({ summary, data, agents }) => {
    if (!s4 || !fleet) return true;
    if (terms.length && data) return agents.some(agent => matches(agent, terms) && (filter === 'total' || category(agent) === filter));
    return filter === 'total' || !summary || summary[filter] > 0;
  });
  const searchButton = <button type="button" className="agent-find" aria-label={search === null ? 'Filter tasks' : 'Close task search'}
    onClick={() => setSearch(search === null ? '' : null)}>
    <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
      <path d={search === null ? 'M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0M15 15l6 6' : 'M5 5l14 14M5 19 19 5'} />
    </svg>
  </button>;
  return (
    <div className="screen agents-home focus-home">
      {Array.from(following, session => <AgentFeed key={session} session={session} />)}
      <header className="top" inert={!!panel || settings}>
        <div className="line focus-tools">
          <ConnectionPill />
          {searchButton}
          <button type="button" className="icon-btn" aria-label="Agent views" onClick={() => setSettings(true)}>
            <svg width="20" height="20" viewBox="0 0 24 24" stroke="currentColor" strokeWidth="1.8" fill="none" aria-hidden="true">
              <path d="M3 7h6m4 0h8M3 17h10m4 0h4M9 5h4v4H9zM13 15h4v4h-4z" />
            </svg>
          </button>
        </div>
        <div className="line spread focus-title">
          <h2>Agents</h2>
          <button type="button" className="agent-view" onClick={() => setSettings(true)}>
            <svg width="17" height="17" viewBox="0 0 24 24" stroke="currentColor" fill="none" strokeWidth="1.7" aria-hidden="true">
              <path d="m2 7 10-5 10 5-10 5zM2 12l10 5 10-5M2 17l10 5 10-5" />
            </svg>
            {fleet ? 'All sessions' : 'By session'} ⌄
          </button>
        </div>
      </header>
      <div className="body" inert={!!panel || settings}>
        <StaleBanner />
        {s4 && team && <div className="team-links">
          <button className="button" type="button" onClick={() => nav.push({ kind: 'orchestration' })}>Orchestration</button>
          <button className="button" type="button" onClick={() => nav.push({ kind: 'settings', section: 'task-agents' })}>Task agents</button>
        </div>}
        {!live ? <Empty title="Loading sessions…" /> : !row ? <Empty title="No sessions running">Open or resume a session from Sessions.</Empty> : <>
          {!fleet ? <section className="focus-deck" aria-label="Agent sessions" aria-roledescription="carousel">
            <AgentParent parent={current} gestures={gestures} content={content} onDetails={() => setPanel({ key: row.key })} />
            {pager}
          </section> : <div className="line agent-overview">
            {parents.length} live {parents.length === 1 ? 'session' : 'sessions'} <span className="grow" />
            <span className="s-running">{totals.running} running</span>
            {totals.failed > 0 && <span className="s-failed">{totals.failed} failed</span>}
          </div>}
          {!fleet && <div className="line spread agent-heading">
            <h3>Subagents</h3>
            <button type="button" onClick={() => setSearch(search === null ? '' : null)}>
              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
                <path d="M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0M15 15l6 6" />
              </svg>
              {search === null ? 'Filter tasks' : 'Clear search'}
            </button>
          </div>}
          {search !== null && <input autoFocus className="input task-search" type="search" placeholder="Filter by task, agent or role…"
            onFocus={event => event.currentTarget.scrollIntoView({ block: 'nearest' })}
            aria-label="Filter subagents by task" value={search} onChange={event => setSearch(event.target.value)} />}
          {s4 && <div className="explorer-tabs" role="group" aria-label="Agent status">
            {(Object.keys(FILTERS) as Filter[]).map(key => <button type="button" key={key} aria-pressed={key === filter}
              className={key === 'failed' && totals.failed ? 's-failed' : undefined} onClick={() => setFilter(key)}>
              {FILTERS[key]} <span>{totals[key]}</span>
            </button>)}
          </div>}
          {visible.map(({ parent, agents, data, expanded, summary }) => {
            const show = expanded || (s4 && searching);
            return <section key={parent.key} className="agent-group">
              {fleet && <div className="agent-parent-row">
                <button type="button" aria-expanded={show} disabled={s4 && searching} onClick={() => toggle(parent.key)}>
                  <span className="grow"><b>{parent.live.title ?? parent.live.label}</b><small><ParentModel parent={parent} /></small></span>
                  {summary && <span className="agent-total">{summary.total} {summary.total === 1 ? 'agent' : 'agents'}</span>}
                  {!(s4 && searching) && <span aria-hidden="true">{show ? '⌄' : '›'}</span>}
                </button>
                <button type="button" aria-label={`Inspect ${parent.live.title ?? parent.live.label}`} onClick={() => {
                  select(parents.indexOf(parent));
                  changeView(false);
                }}>↗</button>
              </div>}
              {show && (!s4 ? <TranscriptAgents session={parent.session} terms={terms} /> : !data ? <p className="muted">Loading subagents…</p> :
                <AgentTree agents={agents} terms={terms} filter={filter} onInspect={agent => {
                  setPanel({ key: parent.key, agent: agent.id, created: agent.created_unix_ms });
                }} />)}
              {show && data?.truncated && <p className="muted small">Only part of the agent list was sent.</p>}
            </section>;
          })}
          {!visible.length && <Empty title="No matching subagents" />}
          {(live.truncated || cards?.truncated || (fleet && ids.length > api.MAX_CARDS)) && <p className="muted small">Some sessions or totals are unavailable.</p>}
        </>}
      </div>
      {settings && <Sheet title="Agent views" onClose={() => setSettings(false)}>
        <div className="option-list">
          <button type="button" className="option" aria-pressed={!fleet} onClick={() => changeView(false)}>By session</button>
          <button type="button" className="option" aria-pressed={fleet} onClick={() => changeView(true)}>All sessions</button>
        </div>
      </Sheet>}
      {selected && !panel?.agent && <ParentDetails parent={selected.parent} onClose={() => setPanel(null)} />}
      {selected && inspected && <AgentInspector key={JSON.stringify(panel)} identity={JSON.stringify(panel)} drafts={drafts}
        agent={inspected} live={selected.parent.live} onClose={() => setPanel(null)} />}
    </div>
  );
}

function AgentTree({ agents, terms, filter, onInspect }: {
  agents: readonly api.AgentView[];
  terms: string[];
  filter: Filter;
  onInspect: (agent: api.AgentView) => void;
}): ReactNode {
  const ordered = useMemo(() => hierarchy(agents), [agents]);
  const visible = ordered.filter(agent => (filter === 'total' || category(agent) === filter) && matches(agent, terms));
  if (!visible.length) return <p className="muted">{agents.length ? 'No matching subagents.' : 'No subagents.'}</p>;
  return <div className="agent-tree">
    {visible.map(agent => (
      <button type="button" key={agent.id} className="agent-row" onClick={() => onInspect(agent)}
        style={{ paddingLeft: 17 + Math.min(agent.depth, 4) * 10 }}>
        <span aria-hidden="true" className={`agent-symbol s-${agent.status}`}>{agent.status === 'running' ? <span className="busy" /> :
          agent.status === 'done' ? '✓' : agent.status === 'parked' ? 'Ⅱ' : '!'}</span>
        <span className="grow">
          <b>{agent.label ? <InlineProse text={agent.label} /> : agent.id}</b>
          <span className="agent-meta">{agent.id} · {shortModel(agent.model)}{agent.thinking && ` · ${agent.thinking}`}</span>
          <span className="agent-price">{tokens(agent.tokens)} tok · {agent.cost === null ? '—' : dollars(agent.cost)}</span>
        </span>
        <span className={`agent-state s-${agent.status}`}>{agent.status}</span><span aria-hidden="true">›</span>
      </button>
    ))}
  </div>;
}

/** Older desktops only expose the subagent ids in recent transcripts. */
function TranscriptAgents({ session, terms }: { session: string; terms: string[] }): ReactNode {
  const nav = useNav();
  const transcript = useTranscript({ feed: 'transcript', session, tail: 300 });
  const ids = useMemo(() => transcript ? subagentIds(transcript.items) : [], [transcript]);
  if (!transcript) return <p className="muted">Loading…</p>;
  const visible = ids.filter(id => terms.every(term => id.toLowerCase().includes(term)));
  if (!visible.length) return <p className="muted">No matching subagents in the recent conversation.</p>;
  return visible.map(id => <button key={id} type="button" className="agent-row"
    onClick={() => nav.push({ kind: 'subagent', session, agent: id })}>{id} ›</button>);
}
