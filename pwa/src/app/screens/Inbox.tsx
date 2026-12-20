import { useMemo, useState } from 'react';
import type { api } from '../../remote/index.ts';
import { isFinal } from '../client.ts';
import { useNav } from '../nav.ts';
import { choices, updatePreferences, usePreferences } from '../preferences.ts';
import { age, describeResult, perform, requestStatusText } from '../ui/format.ts';
import { useCan, useClient, useClientState, useFeed, useNow, useOnline } from '../ui/hooks.ts';
import { ConfirmSheet, ConnectionPill, Empty, Sheet, StaleBanner, useS4 } from '../ui/kit.tsx';
import { InlineProse } from '../ui/Prose.tsx';
import { SettingIcon } from './settings/common.tsx';
import { useEntryGesture, usePullRefresh } from './inbox/gestures.ts';
import '../../styles/inbox.css';

const labels = { agent: 'Agent message', attention: 'Needs input', finished: 'Finished', error: 'Error', exited: 'Exited' };
const icons = {
  agent: 'M4 4h16v14H9l-5 4zM8 9h8m-8 4h5', attention: 'M12 3 2 20h20zM12 9v4m0 3v.5',
  finished: 'M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0Zm-15 0 3.4 3.5L17 9',
  error: 'M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM9 9l6 6m0-6-6 6', exited: 'M4 4h16v16H4zM8 9l3 3-3 3m5 0h3',
  more: 'M5 12h.01M12 12h.01M19 12h.01', close: 'M6 6l12 12M6 18 18 6', folder: 'M3 5h7l3 3h8v12H3zM3 11h18',
  down: 'm6 9 6 6 6-6',
};
function Icon({ name }: { name: keyof typeof icons }) {
  return <svg width="18" height="18" viewBox="0 0 24 24" stroke="currentColor" strokeWidth={name === 'more' ? 4 : 1.8}
    fill="none" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={icons[name]} /></svg>;
}

const filters = ['All', 'Needs input', 'Agents', 'Issues'] as const;
type Filter = typeof filters[number];
type Entry = api.InboxItem;
type Panel = 'options' | 'requests' | 'clear' | { entry: string } | null;
const none: Entry[] = [];
const idOf = (e: Entry) => `${e.live.generation}:${e.at_unix_ms}:${e.live.key}`;
// Agent messages are encoded as attention on the wire, not blocking questions.
const kindOf = (e: Entry) => e.agent_message ? 'agent' : e.kind.type;
const projectName = (project: string) => project.split(/[\\/]/).pop() || project || 'No project';
function preview(e: Entry) {
  if (e.kind.type === 'error' && e.kind.message && !e.body.includes(e.kind.message)) return `${e.kind.message}\n${e.body}`;
  return e.body;
}
function selectEntries(entries: Entry[], project: string | null, query: string, filter: Filter) {
  const terms = query.toLowerCase().trim().split(/\s+/).filter(Boolean);
  const counts = { All: 0, 'Needs input': 0, Agents: 0, Issues: 0 };
  const matches = entries.filter(e => {
    if (project !== null && project !== e.project) return false;
    const kind = kindOf(e);
    if (terms.length) {
      const text = `${e.project} ${e.title} ${labels[kind]} ${preview(e)}`.toLowerCase();
      if (!terms.every(term => text.includes(term))) return false;
    }
    const category = kind === 'agent' ? 'Agents' : kind === 'attention' ? 'Needs input' : kind === 'finished' ? null : 'Issues';
    counts.All++;
    if (category) counts[category]++;
    return filter === 'All' || filter === category;
  });
  matches.sort((a, b) => b.at_unix_ms - a.at_unix_ms);
  return { matches, counts };
}

function Message({ entry }: { entry: Entry }) {
  const text = preview(entry);
  return text ? <span className="ib-preview">{entry.agent_message ? <InlineProse text={text} /> : text}</span> : null;
}

function Notification({ entry, now, priority, grouped, open, actions, dismiss }: {
  entry: Entry; now: number; priority: boolean; grouped: boolean; open: () => void; actions: () => void; dismiss: (() => void) | null;
}) {
  const kind = kindOf(entry);
  const gesture = useEntryGesture(open, actions, dismiss);
  const code = entry.kind.type === 'exited' && entry.kind.code !== null ? ` · ${entry.kind.code}` : '';
  return <article className={`ib-entry ib-${kind}${priority ? ' ib-priority' : ''}`}>
    <div className="ib-swipe" aria-hidden="true">Dismiss</div>
    <div className="ib-front">
      <button type="button" className="ib-open" {...gesture}>
        <span className="ib-symbol"><Icon name={kind} /></span>
        <span className="ib-copy">
          <span className="ib-meta"><b>{labels[kind]}{code}</b>{!grouped && <span>{projectName(entry.project)}</span>}
            <time dateTime={new Date(entry.at_unix_ms).toISOString()}>{age(entry.at_unix_ms, now)}</time></span>
          <strong>{entry.title}</strong><Message entry={entry} />
        </span>
      </button>
      <button type="button" className="ib-more" aria-label={`Actions for ${entry.title}`} onClick={actions}><Icon name="more" /></button>
      {priority && <div className="line wrap ib-actions">
        <button type="button" className="button primary grow" onClick={open}>Open session <SettingIcon name="next" size={15} /></button>
        <button type="button" className="button" disabled={!dismiss} onClick={dismiss ?? undefined}>Dismiss</button>
      </div>}
    </div>
  </article>;
}

function Requests({ close }: { close: () => void }) {
  const client = useClient();
  const requests = useClientState(s => s.requests);
  const can = useCan();
  return <Sheet title="This phone’s requests" icon={<SettingIcon name="device" />} onClose={close}>
    {!requests.length && <Empty title="No recent requests">Actions from this phone and their outcomes appear here.</Empty>}
    {requests.map(request => {
      const final = isFinal(request.status);
      const problem = final ? describeResult(request) : null;
      const tone = problem ? problem.tone === 'error' ? 'danger' : 'warn' : final ? 'ok' : 'accent';
      return <div key={request.seq} className="ib-request line wrap">
        <div className="grow"><b>{request.label}</b>{problem && <p className="muted small">{problem.text}</p>}</div>
        <span className={`chip ${tone}`}>{requestStatusText(request)}</span>
        {request.status === 'unknown' && <button type="button" className="button" disabled={!can(request.op)} onClick={() => {
          void client.resend(request.seq)?.then(view => {
            const result = describeResult(view);
            if (result) client.notify(result.text, result.tone);
          });
        }}>Resend</button>}
        {final && <button type="button" className="icon-btn" onClick={() => client.dismissRequest(request.seq)} aria-label={`Dismiss request ${request.label}`}><Icon name="close" /></button>}
      </div>;
    })}
  </Sheet>;
}

export function InboxScreen() {
  const client = useClient();
  const nav = useNav();
  const can = useCan();
  const online = useOnline();
  const s4 = useS4();
  const now = useNow();
  const inbox = useFeed({ feed: 'inbox' }, 'inbox');
  const live = useFeed({ feed: 'live' }, 'live');
  const requests = useClientState(s => s.requests);
  const { inboxOrder: order } = usePreferences();
  const [panel, setPanel] = useState<Panel>(null);
  const [filter, setFilter] = useState<Filter>('All');
  const [project, setProject] = useState<string | null>(null);
  const [search, setSearch] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const entries = inbox?.inbox.entries ?? none;
  const projects = useMemo(() => [...new Set(entries.map(e => e.project))].sort(), [entries]);
  const { matches, counts } = useMemo(() => selectEntries(entries, project, search ?? '', filter), [entries, project, search, filter]);
  const selected = panel && typeof panel === 'object' ? entries.find(e => idOf(e) === panel.entry) : null;
  const close = () => setPanel(null);
  const modal = Boolean(panel && (typeof panel === 'string' || selected));
  const reset = () => { setFilter('All'); setProject(null); setSearch(null); };
  const grouped = order === 'By project';
  const sections = useMemo(() => {
    const day = new Date(now);
    const today = day.setHours(0, 0, 0, 0);
    const yesterday = day.setDate(day.getDate() - 1);
    const waiting: Entry[] = [];
    const groups = new Map<string, Entry[]>();
    for (const e of matches) {
      if (order === 'Priority' && kindOf(e) === 'attention') { waiting.push(e); continue; }
      const label = grouped ? e.project : e.at_unix_ms >= today ? 'Today' : e.at_unix_ms >= yesterday ? 'Yesterday' : 'Earlier';
      const group = groups.get(label);
      if (group) group.push(e); else groups.set(label, [e]);
    }
    return { waiting, groups };
  }, [matches, order, grouped, now]);
  function open(entry: Entry) {
    const session = live?.sessions.find(s => s.live.key === entry.live.key);
    if (session && session.live.generation !== entry.live.generation) {
      client.notify('This session has restarted. Open it from Sessions.', 'warn');
      return;
    }
    const op = { op: 'inbox_open', live: entry.live } as const;
    if (can(op)) void perform(client, op, `Open “${entry.title}”`);
    nav.push({ kind: 'conversation', session: session?.session ?? null, liveKey: entry.live.key, title: entry.title });
  }
  async function refresh() {
    if (!online || refreshing) return;
    setRefreshing(true);
    try {
      // Repeating subscribe resets the gateway snapshot without releasing the app's badge subscription.
      await client.request({ op: 'subscribe', feed: { feed: 'inbox' } });
    } catch (error) { client.notify(error instanceof Error ? error.message : String(error), 'error'); }
    finally { setRefreshing(false); }
  }
  const pull = usePullRefresh(online && !refreshing, refresh);
  function dismissEntry(entry: Entry) {
    close();
    void perform(client, { op: 'inbox_dismiss', live: entry.live }, `Dismiss “${entry.title}”`, 'Dismissed on desktop.');
  }
  const render = (e: Entry, priority = false) => <Notification key={idOf(e)} entry={e} now={now} grouped={grouped} priority={priority}
    dismiss={can({ op: 'inbox_dismiss', live: e.live }) ? () => dismissEntry(e) : null}
    open={() => open(e)} actions={() => setPanel({ entry: idOf(e) })} />;
  const needsReview = requests.some(r => r.status === 'unknown' || r.status === 'uncertain');
  const clear = { op: 'inbox_clear' } as const;
  return <div className="screen focus-home inbox-home">
    <header className="top" inert={modal}>
      <div className="line focus-tools">
        {search === null ? <ConnectionPill /> : <input className="input grow" autoFocus type="search" aria-label="Search inbox" value={search}
          placeholder="Search inbox…" onChange={event => setSearch(event.target.value)} onKeyDown={event => { if (event.key === 'Escape') setSearch(null); }} />}
        <button type="button" className="icon-btn" aria-label={search === null ? 'Search inbox' : 'Close search'} onClick={() => setSearch(search === null ? '' : null)}>
          {search === null ? <SettingIcon name="search" /> : <Icon name="close" />}</button>
        {s4 && <button type="button" className="icon-btn" aria-label="Notification settings" onClick={() => nav.push({ kind: 'settings', section: 'notifications' })}><SettingIcon name="notifications" size={21} /></button>}
        <button type="button" className="icon-btn" aria-label="Inbox options" onClick={() => setPanel('options')}><Icon name="more" /></button>
      </div>
      <div className="line spread focus-title wrap"><h2>Inbox <span className="count">{entries.length}{inbox?.truncated && '+'}</span></h2>
        <button type="button" className="button ib-requests" onClick={() => setPanel('requests')}><SettingIcon name="device" size={16} />Requests · {requests.length}
          {needsReview && <span className="dot" aria-label="Needs review" />}</button>
      </div>
      <div className="ib-tabs" role="group" aria-label="Filter notifications">{filters.map(f => <button key={f} type="button" aria-pressed={filter === f}
        onClick={() => setFilter(f)}>{f} <span>{counts[f]}</span></button>)}</div>
    </header>
    <div className="body" inert={modal} {...pull.events}>
      <StaleBanner />
      {(pull.label || refreshing) && <div className="ib-pull" role="status">{refreshing ? 'Refreshing…' : pull.label}</div>}
      {inbox?.truncated && <p className="muted small">Only part of the desktop inbox is shown.</p>}
      <div className="line spread ib-heading">
        {project !== null ? <button type="button" className="line" onClick={() => setProject(null)} aria-label="Remove project filter">{project || 'No project'} <Icon name="close" /></button>
          : <b>{sections.waiting.length ? 'Waiting for you' : grouped ? 'Projects' : 'Activity'}</b>}
        <button type="button" className="line" onClick={() => setPanel('options')}>{order} <Icon name="down" /></button>
      </div>
      {!inbox ? <Empty title={online ? 'Loading inbox…' : 'Connect to see the inbox'} /> : !entries.length ? <Empty title="All caught up">Questions, agent messages and completed turns appear here.</Empty>
        : !matches.length ? <Empty title="No matching notifications"><button className="button" type="button" onClick={reset}>Reset filters</button></Empty> : <>
          {sections.waiting.map(e => render(e, true))}
          {Array.from(sections.groups, ([name, rows]) => grouped ? <details key={name} open className="ib-list ib-project">
            <summary><Icon name="folder" /><b>{name || 'No project'}</b><span>{rows.length}</span><Icon name="down" /></summary>
            {rows.map(e => render(e))}</details> : <section key={name} className="ib-day">
              <h3>{name} <span>{rows.length}</span></h3><div className="ib-list">{rows.map(e => render(e))}</div></section>)}
        </>}
    </div>
    {panel === 'requests' && <Requests close={close} />}
    {panel === 'options' && <Sheet title="Inbox options" icon={<SettingIcon name="omp" />} onClose={close}>
      <div className="option-list">{choices.inboxOrder.map(value => <button type="button" key={value} className="option" aria-pressed={order === value}
        onClick={() => { updatePreferences({ inboxOrder: value }); close(); }}>{value}</button>)}</div>
      <label className="ib-select">Project<select value={project === null ? '' : `:${project}`} onChange={event => { setProject(event.target.value ? event.target.value.slice(1) : null); close(); }}>
        <option value="">All projects</option>{projects.map(p => <option key={p} value={`:${p}`}>{p || 'No project'}</option>)}
      </select></label>
      <div className="buttons pair"><button className="button" type="button" disabled={!online || refreshing} onClick={() => { close(); void refresh(); }}><SettingIcon name="sync" /> Refresh</button>
        <button className="button danger" type="button" disabled={!entries.length || !can(clear)} onClick={() => setPanel('clear')}>Clear all</button></div>
      <p className="muted small">Swipe left to dismiss on the desktop too. Hold a notification for more actions.</p>
    </Sheet>}
    {selected && <Sheet title={selected.title} onClose={close} icon={<Icon name={kindOf(selected)} />}>
      <div className="ib-detail"><b>{labels[kindOf(selected)]} · {selected.project}</b><Message entry={selected} /></div>
      <button className="button primary block" type="button" onClick={() => open(selected)}>Open session</button>
      <button className="button block spaced" type="button" onClick={() => { reset(); setProject(selected.project); close(); }}>Show only this project</button>
      <button className="button block spaced" type="button" disabled={!can({ op: 'inbox_dismiss', live: selected.live })}
        onClick={() => dismissEntry(selected)}>Dismiss on phone and desktop</button>
    </Sheet>}
    {panel === 'clear' && <ConfirmSheet title="Clear the entire inbox?" message="This also dismisses notifications on the desktop, including those hidden by filters. Phone requests are kept."
      facts={[[ 'Notifications', inbox?.truncated ? 'All' : entries.length ]]} confirm="Clear all" onCancel={close} disabled={!can(clear) || !entries.length}
      onConfirm={() => { close(); reset(); void perform(client, clear, 'Clear the inbox'); }} />}
  </div>;
}
