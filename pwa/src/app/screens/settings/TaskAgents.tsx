import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../../../remote/index.ts';
import { perform, succeeded } from '../../ui/format.ts';
import { useClient, useClientState, useFeed, useOnline } from '../../ui/hooks.ts';
import { Empty, Sheet, useS4 } from '../../ui/kit.tsx';
import { InlineProse, Prose, ProsePreview } from '../../ui/Prose.tsx';
import '../../../styles/task-agents.css';
import {
  type ModelIndex, type OpenAgent, chainSummary, describePattern, dirKey, followAgent, modelIndex, pickInto, splitChain,
  withLevel,
} from './agentModels.ts';
import { ask, errorText, ReadOnlyNote, SectionScreen, SettingIcon, ToggleRow, useManage } from './common.tsx';
import { ModelPicker } from './ModelPicker.tsx';

type Catalog = Extract<api.Resp, { type: 'agent_catalog' }>;

export function TaskAgents() {
  const s4 = useS4();
  const supported = useClientState(s => s.welcome?.features.includes(api.FEATURE_TEAM));
  const online = useOnline();
  return <SectionScreen title="Task agents">
    {s4 && supported ? <Definitions /> : <Empty title={online ? 'Update OmpDeck on the desktop' : 'Connect to see task agents'} />}
  </SectionScreen>;
}

function Definitions() {
  const client = useClient();
  const manage = useManage();
  const online = useOnline();
  const projects = useFeed({ feed: 'projects' }, 'projects');
  const models = useClientState(s => s.models?.models ?? null);
  const [project, setProject] = useState('');
  const [query, search] = useState('');
  const [revision, reload] = useState(0);
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [loading, setLoading] = useState(true);
  const [selection, select] = useState<OpenAgent | 'new' | null>(null);
  const editing = useRef(selection);
  editing.current = selection;
  // Also after a reconnect: the desktop takes edits only for the listing it sent on this connection.
  useEffect(() => {
    if (!online) return;
    let current = true;
    setLoading(true);
    void ask(client, { op: 'agent_catalog', project: project || null }, 'Task agents').then(r => {
      if (!current) return;
      setLoading(false);
      if (r?.type !== 'agent_catalog') return;
      setCatalog(r);
      const open = editing.current;
      if (open === null || open === 'new') return;
      const now = followAgent(open, r.dirs);
      select(now);
      if (now === null) client.notify(`${open.agent.name} is no longer in this list.`, 'warn');
    });
    // Names only; the picker loads the list itself and says when that fails.
    void client.loadModels().catch(() => undefined);
    return () => { current = false; };
  }, [client, online, project, revision]);
  const index = useMemo(() => modelIndex(models, catalog?.roles ?? []), [models, catalog?.roles]);
  const terms = query.toLowerCase().trim().split(/\s+/);
  const dirs = catalog?.dirs ?? [];
  const names = new Set(dirs.flatMap(d => d.scope === 'Bundled' ? [] : d.agents.filter(a => !a.issue).map(a => a.name)));
  const groups = dirs.map(dir => ({ dir, agents: dir.agents.map(agent => {
    const chain = agent.model_override ?? agent.model;
    return { agent, chain, summary: chainSummary(splitChain(chain), agent.thinking, index) };
  }).filter(({ agent, chain, summary }) => {
    const text = `${agent.name} ${agent.description} ${chain ?? ''} ${summary} ${dir.display}`.toLowerCase();
    return terms.every(term => text.includes(term));
  }) }));
  return <div className="definitions">
    <div className="agent-tools">
      <select className="input grow" aria-label="Project scope" value={project} disabled={!online || loading} onChange={e => { setCatalog(null); setProject(e.target.value); }}>
        <option value="">Personal & built-in</option>
        {projects?.projects.map(p => <option value={p.id} key={p.id}>{p.display}</option>)}
      </select>
      <button type="button" className="icon-btn" aria-label="Reload agents" disabled={!online || loading} onClick={() => reload(n => n + 1)}><SettingIcon name="sync" /></button>
    </div>
    <div className="agent-tools"><input type="search" className="input grow" placeholder="Filter agents" aria-label="Filter agents" value={query} onChange={e => search(e.target.value)} />
      <button type="button" className="button primary" disabled={!manage || loading || !dirs.some(d => d.scope !== 'Bundled')} onClick={() => select('new')}>New agent</button></div>
    {online && !manage && <ReadOnlyNote need="manage" />}
    {!catalog ? <Empty title={!online ? 'Connect to load definitions' : loading ? 'Loading definitions…' : 'Could not load definitions'}>{online && !loading && 'Use Reload agents to try again.'}</Empty> : <>
      {catalog.settings_error && <p className="warn">Overrides and enabled state unavailable: {catalog.settings_error}</p>}
      {catalog.truncated && <p className="warn">Some definitions did not fit. Select a narrower scope or check the desktop.</p>}
      {groups.map(({ dir, agents }) => (agents.length > 0 || dir.error) && <section key={dir.id}>
        <h3 className="settings-label">{dir.display}</h3>{dir.error && <p className="warn">{dir.error}</p>}
        {agents.length > 0 && <div className="card">{agents.map(({ agent: a, summary }) => <button type="button" className={`hub-row${a.disabled || a.issue ? ' idle' : ''}`} key={a.id} onClick={() => select({ dir, agent: a })}>
          <SettingIcon name="task-agents" /><span className="grow"><b>{a.name}</b>
          <small>{a.issue ? `Skipped: ${a.issue}` : <InlineProse text={a.description} />}</small>
          <small className="agent-model-line">{summary}</small></span>
          <span className="agent-marks">
            {a.disabled && <span className="chip warn">Off</span>}
            {dir.scope === 'Bundled' && names.has(a.name) && <span className="chip">Replaced</span>}
            {a.model_override && <span className="chip accent">Override</span>}
          </span>
          <SettingIcon name="next" size={15} />
        </button>)}</div>}
      </section>)}
      {!groups.some(g => g.agents.length) && <Empty title={query ? 'No matching agents' : 'No agent definitions'} />}
      <p className="muted small">Project definitions take priority over personal and built-in agents in their folder. Changes apply to the next task.</p>
      {selection && <Editor selection={selection} catalog={catalog} index={index} ready={!loading} close={() => select(null)} saved={() => { select(null); reload(n => n + 1); }} />}
    </>}
  </div>;
}

const entryLabel = (i: number): string => (i === 0 ? 'Primary' : `Fallback ${i}`);

/** The ordered models as they are now. */
function Chain({ chain, agentLevel, index }: { chain: string[]; agentLevel: string | null; index: ModelIndex }) {
  if (chain.length === 0) return <p className="muted">Runs on the model of the session that starts it{agentLevel && `, at ${agentLevel} effort`}.</p>;
  return <ol className="agent-chain">{chain.map((pattern, i) => {
    const view = describePattern(pattern, agentLevel, index);
    const level = view.level ?? view.inherited;
    return <li key={i}><span className="agent-number">{i + 1}</span>
      <span className="grow"><b>{view.title}</b>{view.detail && <small>{view.detail}</small>}</span>
      {level && <span className="chip">{level}</span>}</li>;
  })}</ol>;
}

/** The ordered models as an edit: each opens the picker, which also adds a fallback. */
function ChainEditor({ chain, set, pick, agentLevel, empty, index }: {
  chain: string[]; set: (v: string[]) => void; pick: (i: number) => void; agentLevel: string | null; empty: string; index: ModelIndex;
}) {
  const move = (from: number, to: number) => set(chain.with(to, chain[from]!).with(from, chain[to]!));
  return <div className="agent-models" role="group" aria-label="Models">
    {!chain.length && <p className="muted">{empty}</p>}
    {chain.map((pattern, i) => {
      const view = describePattern(pattern, agentLevel, index);
      const label = entryLabel(i);
      return <div className="agent-entry" key={i}>
        <div className="agent-entry-head">
          <span className={`chip${i ? '' : ' accent'}`}>{label}</span>
          {chain.length > 1 && <>
            <button type="button" className="icon-btn" aria-label={`Move ${label} up`} disabled={!i} onClick={() => move(i, i - 1)}><SettingIcon name="up" size={17} /></button>
            <button type="button" className="icon-btn" aria-label={`Move ${label} down`} disabled={i === chain.length - 1} onClick={() => move(i, i + 1)}><SettingIcon name="down" size={17} /></button>
          </>}
          <button type="button" className="icon-btn" aria-label={`Remove ${label}`} onClick={() => set(chain.filter((_, j) => i !== j))}><SettingIcon name="close" size={17} /></button>
        </div>
        <button type="button" className="agent-pick" data-entry={i} aria-label={`${label} model: ${view.title}`} onClick={() => pick(i)}>
          <span className="grow"><b>{view.title}</b>{view.detail && <small>{view.detail}</small>}</span>
          <SettingIcon name="next" size={15} />
        </button>
        {view.levels.length > 0 && <label className="agent-level"><span>Effort</span>
          <select className="input" aria-label={`${label} effort`} value={view.level ?? ''} onChange={e => set(chain.with(i, withLevel(view.base, e.target.value || null)))}>
            <option value="">{view.inherited ? `Default (${view.inherited})` : 'Default'}</option>
            {view.levels.map(level => <option key={level}>{level}</option>)}</select></label>}
      </div>;
    })}
    <button type="button" className="button block agent-add" data-entry={chain.length} onClick={() => pick(chain.length)}>
      <SettingIcon name="plus" size={17} />{chain.length ? 'Add fallback' : 'Choose model'}</button>
  </div>;
}

function Editor({ selection, catalog, index, ready, close, saved }: {
  selection: OpenAgent | 'new'; catalog: Catalog; index: ModelIndex;
  /** False while a new listing is on its way: the desktop refuses edits based on the old one. */
  ready: boolean;
  close: () => void; saved: () => void;
}) {
  const client = useClient();
  const manage = useManage();
  const { agent: a, dir } = selection === 'new' ? { agent: null, dir: null } : selection;
  const bundled = dir?.scope === 'Bundled';
  const dirs = catalog.dirs.filter(d => d.scope !== 'Bundled');
  const [target, destination] = useState(() => dirs[0] ? dirKey(dirs[0]) : '');
  const [name, rename] = useState('');
  const [description, describe] = useState('');
  const [body, write] = useState('');
  const [chain, setChain] = useState<string[]>([]);
  /** The definition this edit started from. */
  const [basis, startFrom] = useState(a);
  const [busy, saving] = useState(false);
  const [mode, edit] = useState<'main' | 'models' | 'prompt' | 'delete' | 'customize'>('main');
  const [picking, pick] = useState<number | null>(null);
  const [refresh, refreshed] = useState<{ busy: boolean; error: string | null }>({ busy: false, error: null });
  const fresh = useRef(false);
  const load = useCallback(() => {
    refreshed({ busy: true, error: null });
    client.loadModels(true).then(
      () => {
        fresh.current = true;
        refreshed({ busy: false, error: null });
      },
      (error: unknown) => refreshed({ busy: false, error: errorText(error) }),
    );
  }, [client]);
  // Once per editor, so a provider the desktop logged in to since shows up without asking.
  const choosing = picking !== null;
  useEffect(() => {
    if (choosing && !fresh.current) load();
  }, [choosing, load]);
  // Back on the entry the picker was opened from, with its place in the sheet.
  const entries = useRef<HTMLFieldSetElement>(null);
  const from = useRef<number | null>(null);
  useEffect(() => {
    if (picking !== null) from.current = picking;
    else if (from.current !== null) {
      entries.current?.querySelector<HTMLElement>(`[data-entry='${from.current}']`)?.focus();
      from.current = null;
    }
  }, [picking]);
  const model = chain.join(', ') || null;
  const own = splitChain(a?.model ?? null).join(', ') || null;
  const override = splitChain(a?.model_override ?? null).join(', ') || null;
  // A built-in is edited from what it runs on now, so a fallback can be added to omp's own choice.
  const editable = bundled ? (override ?? own) : own;
  const unchanged = model === editable || (bundled && model === null && override === null);
  const changed = !a || !basis ? false
    : mode === 'models' ? a.model !== basis.model || a.model_override !== basis.model_override
    : mode === 'prompt' && a.prompt !== basis.prompt;
  const start = (next: 'models' | 'prompt') => {
    startFrom(a);
    setChain(splitChain(editable));
    write(a?.prompt ?? '');
    edit(next);
  };
  const destinationId = dirs.find(d => dirKey(d) === target)?.id;
  const save = async (change: api.AgentChange, id = a?.id) => {
    if (busy || !manage || !ready || id === undefined) return;
    saving(true);
    const view = await perform(client, { op: 'agent_change', target: id, change }, 'Update task agent', 'Task agent updated');
    if (succeeded(view)) saved();
    else saving(false);
  };
  if (picking !== null) {
    const old = chain[picking];
    return <Sheet title={`${entryLabel(picking)} model`} icon={<SettingIcon name="layers" />} onClose={() => pick(null)}>
      <ModelPicker index={index} current={old === undefined ? null : describePattern(old, null, index).base} refreshing={refresh.busy} error={refresh.error} onRefresh={load}
        onPick={base => { setChain(pickInto(chain, picking, base, index)); pick(null); }} />
    </Sheet>;
  }
  const location = <label>Save in<select className="input" value={target} onChange={e => destination(e.target.value)}>{dirs.map(d => <option key={d.id} value={dirKey(d)}>{d.display}</option>)}</select></label>;
  const prompt = <label>System prompt<textarea rows={7} className="input mono" value={body} onChange={e => write(e.target.value)} /></label>;
  const models = <ChainEditor chain={chain} set={setChain} pick={pick} agentLevel={a?.thinking ?? null} index={index}
    empty={bundled ? `No model chosen. Saving goes back to omp’s own: ${chainSummary(splitChain(own), a?.thinking ?? null, index)}.` : 'No model chosen: it runs on the model of the session that starts it.'} />;
  const actions = (primary: ReactNode) => <div className="buttons pair"><button type="button" className="button" onClick={() => edit('main')}>Cancel</button>{primary}</div>;
  const titles = { main: a?.name ?? 'New agent', models: `${a?.name} · models`, prompt: `${a?.name} · prompt`, customize: `Customize ${a?.name}`, delete: `Delete ${a?.name}?` };
  return <Sheet title={titles[mode]} icon={<SettingIcon name={mode === 'delete' ? 'delete' : 'task-agents'} />} destructive={mode === 'delete'} onClose={() => { if (!busy) close(); }}>
    {changed && <p className="warn" role="status">{a?.name} changed on the desktop while this was open. Saving replaces that change.</p>}
    {a && dir && mode === 'main' && <div className="agent-editor">
      <Prose text={a.description} />{a.issue && <p className="warn">Skipped: {a.issue}</p>}
      <div className="line wrap"><span className="chip">{bundled ? 'Built-in' : dir.display}</span>{a.disabled && <span className="chip warn">Off</span>}</div>
      <h4>Models{override && <span className="chip accent">Override</span>}</h4>
      <Chain chain={splitChain(override ?? own)} agentLevel={a.thinking} index={index} />
      {override && <small>{bundled ? 'omp’s own' : 'In the file'}: {chainSummary(splitChain(own), a.thinking, index)}</small>}
      {a.prompt === null ? <p className="muted">The system prompt is too large to edit on this phone.</p> :
        <details><summary>System prompt</summary><ProsePreview text={a.prompt} maxLines={24} /></details>}
    </div>}
    <fieldset className="agent-editor" ref={entries} disabled={!manage || busy || !ready}>
      {!a ? <>{location}<label>Name<input className="input" autoCapitalize="none" maxLength={64} placeholder="api-reviewer" value={name} onChange={e => rename(e.target.value)} /></label>
        <label>Description<input className="input" value={description} onChange={e => describe(e.target.value)} /></label>
        <h4>Models</h4>{models}{prompt}<button type="button" className="button primary" disabled={!destinationId || !name || !description.trim() || !body.trim()} onClick={() => save({ type: 'create', name, description, body, model }, destinationId)}>Create agent</button></>
      : mode === 'delete' ? <><p>This removes the file from {dir?.display} permanently. A lower-priority definition may take its place.</p>
        {actions(<button type="button" className="button danger" onClick={() => save({ type: 'delete' })}>Confirm deletion</button>)}</>
      : mode === 'customize' ? <>{location}<p>The editable copy takes priority over this built-in. Existing files are never overwritten.</p>
        {actions(<button type="button" className="button primary" disabled={!destinationId} onClick={() => save({ type: 'customize', name: a.name }, destinationId)}>Create copy</button>)}</>
      : mode === 'models' ? <><p className="muted">omp tries these in order{bundled && ', in every project'}.</p>
        {!bundled && override && <p className="warn">An override is active: {chainSummary(splitChain(override), a.thinking, index)}. It wins over this file until you remove it.</p>}{models}
        {actions(<button type="button" className="button primary" disabled={unchanged} onClick={() => save({ type: bundled ? 'override' : 'model', model })}>Save models</button>)}</>
      : mode === 'prompt' ? <>{prompt}{actions(<button type="button" className="button primary" disabled={body === a.prompt} onClick={() => save({ type: 'prompt', body })}>Save prompt</button>)}</>
      : <>
        <div className="buttons pair">
          <button type="button" className="button primary" disabled={bundled && !!catalog.settings_error} onClick={() => start('models')}>Edit models</button>
          {bundled ? <button type="button" className="button" onClick={() => edit('customize')}>Customize</button> : <button type="button" className="button" disabled={a.prompt === null} onClick={() => start('prompt')}>Edit prompt</button>}
        </div>
        {override && <button type="button" className="button" onClick={() => save({ type: 'override', model: null })}>Remove override</button>}
        <ToggleRow title="Enabled" hint="In every project" on={!a.disabled} disabled={!manage || busy || !ready || !!catalog.settings_error || !!a.issue} onChange={on => void save({ type: 'enabled', on })} />
        {!bundled && <button type="button" className="button danger-text" onClick={() => edit('delete')}>Delete agent</button>}
      </>}
    </fieldset>
    {busy && <p role="status">Saving…</p>}
  </Sheet>;
}
