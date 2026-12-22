import { useEffect, useState } from 'react';
import { api } from '../../../remote/index.ts';
import { perform, succeeded } from '../../ui/format.ts';
import { useClient, useClientState, useFeed, useOnline } from '../../ui/hooks.ts';
import { Empty, Sheet, useS4 } from '../../ui/kit.tsx';
import { InlineProse, Prose, ProsePreview } from '../../ui/Prose.tsx';
import { ask, ReadOnlyNote, SectionScreen, SettingIcon, useManage } from './common.tsx';

type Catalog = Extract<api.Resp, { type: 'agent_catalog' }>;
type Selection = { dir: api.AgentDirectory; agent: api.AgentDefinition };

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
  const [project, setProject] = useState('');
  const [query, search] = useState('');
  const [revision, reload] = useState(0);
  const [catalog, setCatalog] = useState<Catalog | null>(null);
  const [loading, setLoading] = useState(true);
  const [selection, select] = useState<Selection | 'new' | null>(null);
  useEffect(() => {
    if (!online) return;
    let current = true;
    setLoading(true);
    select(null);
    void ask(client, { op: 'agent_catalog', project: project || null }, 'Task agents').then(r => {
      if (!current) return;
      setCatalog(r?.type === 'agent_catalog' ? r : null);
      setLoading(false);
    });
    void client.loadModels().catch(() => undefined);
    return () => { current = false; };
  }, [client, online, project, revision]);
  const terms = query.toLowerCase().trim().split(/\s+/);
  const dirs = catalog?.dirs ?? [];
  const names = new Set(dirs.flatMap(d => d.scope === 'Bundled' ? [] : d.agents.filter(a => !a.issue).map(a => a.name)));
  const groups = dirs.map(dir => ({ dir, agents: dir.agents.filter(a => {
    const text = `${a.name} ${a.description} ${a.model_override ?? a.model ?? ''} ${dir.display}`.toLowerCase();
    return terms.every(term => text.includes(term));
  }) }));
  return <div className="definitions">
    <div className="team-line">
      <select className="input grow" aria-label="Project scope" value={project} disabled={!online || loading} onChange={e => setProject(e.target.value)}>
        <option value="">Personal & built-in</option>
        {projects?.projects.map(p => <option value={p.id} key={p.id}>{p.display}</option>)}
      </select>
      <button type="button" className="icon-btn" aria-label="Reload agents" disabled={!online || loading} onClick={() => reload(n => n + 1)}><SettingIcon name="sync" /></button>
    </div>
    <div className="team-line"><input type="search" className="input grow" placeholder="Filter agents" aria-label="Filter agents" value={query} onChange={e => search(e.target.value)} />
      <button type="button" className="button primary" disabled={!manage || loading || !dirs.some(d => d.scope !== 'Bundled')} onClick={() => select('new')}>New agent</button></div>
    {online && !manage && <ReadOnlyNote need="manage" />}
    {!online && !catalog ? <Empty title="Connect to load definitions" /> : loading ? <Empty title="Loading definitions…" /> : !catalog ? <Empty title="Could not load definitions">Use Reload agents to try again.</Empty> : <>
      {catalog.settings_error && <p className="warn">Overrides and enabled state unavailable: {catalog.settings_error}</p>}
      {catalog.truncated && <p className="warn">Some definitions did not fit. Select a narrower scope or check the desktop.</p>}
      {groups.map(({dir, agents}) => (agents.length > 0 || dir.error) && <section key={dir.id}>
        <h3 className="settings-label">{dir.display}</h3>{dir.error && <p className="warn">{dir.error}</p>}
        <div className="card">{agents.map(a => <button type="button" className="hub-row" key={a.id} onClick={() => select({ dir, agent: a })}>
          <SettingIcon name="task-agents" /><span className="grow"><b>{a.name}</b>
          <small>{a.issue ? `Skipped: ${a.issue}` : <InlineProse text={a.description} />}</small>
          <small className="mono">{a.model_override ? `Override · ${a.model_override}` : a.model ?? 'Session model'}{a.thinking && ` · ${a.thinking}`}</small></span>
          {a.disabled ? <span className="chip warn">Off</span> : dir.scope === 'Bundled' && names.has(a.name) ? <span className="chip">Replaced</span> : null}
          <SettingIcon name="next" size={15} />
        </button>)}</div>
      </section>)}
      {!groups.some(g => g.agents.length) && <Empty title={query ? 'No matching agents' : 'No agent definitions'} />}
      <p className="muted small">Project definitions take priority over personal and built-in agents in their folder. Changes apply to the next task.</p>
      {selection && <Editor selection={selection} catalog={catalog} close={() => select(null)} saved={() => { select(null); reload(n => n + 1); }} />}
    </>}
  </div>;
}

const levels = ['auto', 'off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'persistent'];
function ModelOrder({ patterns, set, roles }: { patterns: string[]; set: (v: string[]) => void; roles: string[] }) {
  const models = useClientState(s => s.models?.models);
  return <>
    <datalist id="agent-models">{roles.map(r => <option key={r} value={r.split(' = ')[0]}>{r}</option>)}{models?.map(m => <option key={m.selector} value={m.selector}>{m.name}</option>)}</datalist>
    {!patterns.length && <p className="muted">No model selected. Use the inherited model.</p>}
    {patterns.map((pattern, i) => {
      const suffix = pattern.match(/:(auto|off|minimal|low|medium|high|xhigh|max|persistent)$/);
      const base = suffix ? pattern.slice(0, -suffix[0].length) : pattern;
      const update = (v: string) => set(patterns.with(i, v));
      const label = i ? `Fallback ${i}` : 'Primary';
      return <div className="agent-pattern" key={i}>
        <label>{label}<input className="input mono" list="agent-models" autoCapitalize="none" autoComplete="off" placeholder="Model or @role" value={base} onChange={e => update(e.target.value + (suffix?.[0] ?? ''))} /></label>
        <div className="team-line"><select className="input grow" aria-label={`${label} effort`} value={suffix?.[1] ?? ''} onChange={e => update(base + (e.target.value ? `:${e.target.value}` : ''))}>
          <option value="">Default effort</option>{levels.map(level => <option key={level}>{level}</option>)}</select>
          <button className="icon-btn" aria-label={`Move ${label} up`} disabled={!i} onClick={() => set(patterns.with(i - 1, pattern).with(i, patterns[i - 1]))}>↑</button>
          <button className="icon-btn" aria-label={`Move ${label} down`} disabled={i === patterns.length - 1} onClick={() => set(patterns.with(i + 1, pattern).with(i, patterns[i + 1]))}>↓</button>
          <button className="icon-btn" aria-label={`Remove ${label}`} onClick={() => set(patterns.filter((_, j) => i !== j))}>×</button>
        </div>
      </div>;
    })}
    <button className="button block" onClick={() => set([...patterns, ''])}>{patterns.length ? 'Add fallback' : 'Choose primary'}</button>
    {roles.length > 0 && <details><summary>Model roles</summary>{roles.map(r => <code key={r}>{r}</code>)}</details>}
  </>;
}

function Editor({ selection, catalog, close, saved }: { selection: Selection | 'new'; catalog: Catalog; close: () => void; saved: () => void }) {
  const client = useClient();
  const manage = useManage();
  const a = selection === 'new' ? null : selection.agent;
  const bundled = selection !== 'new' && selection.dir.scope === 'Bundled';
  const dirs = catalog.dirs.filter(d => d.scope !== 'Bundled');
  const [target, destination] = useState(dirs[0]?.id ?? '');
  const [name, rename] = useState('');
  const [description, describe] = useState('');
  const [body, write] = useState(a?.prompt ?? '');
  const [patterns, set] = useState(() => ((bundled ? a?.model_override : a?.model) ?? '').split(',').map(v => v.trim()).filter(Boolean));
  const [busy, saving] = useState(false);
  const [mode, edit] = useState<'main' | 'models' | 'prompt' | 'delete' | 'customize'>('main');
  const invalid = patterns.some(p => !p.trim() || p.includes(',') || p.startsWith(':'));
  const model = patterns.map(p => p.trim()).join(', ') || null;
  const save = async (change: api.AgentChange, id = a?.id ?? target) => {
    if (busy || !manage) return;
    saving(true);
    const view = await perform(client, { op: 'agent_change', target: id, change }, 'Update task agent', 'Task agent updated');
    if (succeeded(view)) saved();
    else saving(false);
  };
  const location = <label>Save in<select className="input" value={target} onChange={e => destination(e.target.value)}>{dirs.map(d => <option key={d.id} value={d.id}>{d.display}</option>)}</select></label>;
  const prompt = <label>System prompt<textarea rows={7} className="input mono" value={body} onChange={e => write(e.target.value)} /></label>;
  const order = <ModelOrder patterns={patterns} set={set} roles={catalog.roles} />;
  return <Sheet title={a?.name ?? 'New agent'} destructive={mode === 'delete'} onClose={() => { if (!busy) close(); }}>
    {a && mode === 'main' && <div className="agent-editor">
      <Prose text={a.description} />{a.issue && <p className="warn">Skipped: {a.issue}</p>}
      <small>{bundled ? 'Built-in · read-only file' : selection !== 'new' && selection.dir.display}</small>
      <code>{a.model ?? 'Session model'}{a.thinking && ` · ${a.thinking}`}</code>
      {a.model_override && <p>Global override: {a.model_override}</p>}
      {a.prompt === null ? <p>Prompt too large to edit on this phone.</p> :
        <details><summary>System prompt</summary><ProsePreview text={a.prompt} maxLines={24} /></details>}
    </div>}
    <fieldset className="agent-editor" disabled={!manage || busy}>
      {!a ? <>{location}<label>Name<input className="input" autoCapitalize="none" maxLength={64} placeholder="api-reviewer" value={name} onChange={e => rename(e.target.value)} /></label>
        <label>Description<input className="input" value={description} onChange={e => describe(e.target.value)} /></label>
        {order}{prompt}<button className="button primary" disabled={invalid || !target || !name || !description.trim() || !body.trim()} onClick={() => save({ type: 'create', name, description, body, model })}>Create agent</button></>
      : mode === 'delete' ? <><p>Delete {a.name} from {selection !== 'new' && selection.dir.display}? This removes the file permanently. A lower-priority definition may take its place.</p>
        <button className="button danger" onClick={() => save({ type: 'delete' })}>Confirm deletion</button></>
      : mode === 'customize' ? <>{location}<p>The editable copy takes priority over this built-in. Existing files are never overwritten.</p><button className="button primary" disabled={!target} onClick={() => save({ type: 'customize', name: a.name }, target)}>Create copy</button></>
      : mode === 'models' ? <>{order}<button className="button primary" disabled={invalid} onClick={() => save({ type: bundled ? 'override' : 'model', model })}>Save models</button></>
      : mode === 'prompt' ? <>{prompt}<button className="button primary" disabled={body === a.prompt} onClick={() => save({ type: 'prompt', body })}>Save prompt</button></>
      : <>
        {a.model_override && <button className="button" onClick={() => save({ type: 'override', model: null })}>Remove override</button>}
        <button className="button primary" disabled={bundled && !!catalog.settings_error} onClick={() => edit('models')}>{bundled ? 'Override models' : 'Edit models'}</button>
        {bundled ? <button className="button" onClick={() => edit('customize')}>Customize</button> : <button className="button" disabled={a.prompt === null} onClick={() => edit('prompt')}>Edit prompt</button>}
        <button className="button" disabled={!!catalog.settings_error || !!a.issue} onClick={() => save({ type: 'enabled', on: a.disabled })}>{a.disabled ? 'Enable' : 'Disable'} across projects</button>
        {!bundled && <button className="button danger-text" onClick={() => edit('delete')}>Delete agent</button>}
      </>}
      {mode !== 'main' && <button className="button" onClick={() => edit('main')}>Cancel</button>}
    </fieldset>
    {busy && <p role="status">Saving…</p>}
  </Sheet>;
}
