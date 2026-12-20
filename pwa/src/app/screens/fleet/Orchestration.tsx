import { useState } from 'react';
import { api } from '../../../remote/index.ts';
import { useNav } from '../../nav.ts';
import { DetailHeader } from '../../ui/DetailHeader.tsx';
import { isLiteralResult } from '../../transcript/prose.ts';
import { InlineProse, ProsePreview } from '../../ui/Prose.tsx';
import { dollars, shortModel } from '../../ui/format.ts';
import { useClientState, useFeed, useOnline } from '../../ui/hooks.ts';
import { Empty, StaleBanner, useS4 } from '../../ui/kit.tsx';
import { progressSummary } from '../../ui/progress-model.ts';
import '../../../styles/team.css';

type Node = Extract<api.TeamRow, { type: 'session' }>;
const filters = ['Overview', 'Results', 'Risks'] as const;
function risk(node: Node) {
  return node.blocked || !!node.conflicts.length || !!node.overlap.length || !!node.warning;
}

function Open({ session, title }: { session: string | null; title: string }) {
  const nav = useNav();
  return session && <button type="button" className="button" onClick={() => nav.push({ kind: 'conversation', session, title, liveKey: null })}>Open chat</button>;
}

function Report({ text }: { text: string }) {
  // Keep the gateway's kind prefix outside the first Markdown line.
  const separator = text.indexOf(' · ');
  return <div className="team-report">
    {separator >= 0 && <small>{text.slice(0, separator)}</small>}
    <Reply text={separator < 0 ? text : text.slice(separator + 3)} />
  </div>;
}

function Reply({ text, literal = false }: { text: string; literal?: boolean }) {
  return literal || isLiteralResult(text)
    ? <pre className="prose-source">{text}</pre>
    : <ProsePreview text={text} maxLines={24} />;
}

function Child({ node, parent, results }: { node: Node; parent?: string; results: boolean }) {
  const nav = useNav();
  const progress = node.progress && progressSummary(node.progress);
  const state = node.status.state === 'exited' ? node.status.clean ? 'Exited' : 'Failed' : !node.live ? 'Saved' : node.status.state;
  return <article className={`card team-node${node.depth ? ' child' : ''}`}>
    <div className="team-line"><small>{node.depth ? `Child of ${parent}` : 'Parent session'}</small><span className="chip" data-state={state}>{state}</span></div>
    <b>{node.title}</b>
    <small>{[node.model && shortModel(node.model), node.thinking, node.cost !== null ? dollars(node.cost) : null, node.branch].filter(Boolean).join(' · ')}</small>
    {progress && progress.total > 0 && <div className="team-line"><progress value={progress.completed} max={progress.total} /><small>{progress.completed}/{progress.total}</small></div>}
    {progress?.current && <p><InlineProse text={progress.current.content} /></p>}
    {node.progress?.goal && <p><InlineProse text={node.progress.goal.objective} /></p>}
    {!!node.decisions && <p className="warn">{node.decisions} pending {node.decisions === 1 ? 'decision' : 'decisions'}</p>}
    {node.report && <Report text={node.report} />}
    {node.finish && <p className={node.blocked ? 'danger-text' : 'accent'}>{node.finish}</p>}
    {!!node.conflicts.length && <div className="danger-text">Likely merge conflicts{node.conflicts.map(file => <code key={file}>{file}</code>)}</div>}
    {!!node.overlap.length && <div className="warn">Shared files · not necessarily conflicts{node.overlap.map(file => <code key={file}>{file}</code>)}</div>}
    {node.warning && <p className="warn">Incomplete comparison: {node.warning}</p>}
    {node.result && <details open={results}><summary>Latest reply</summary><Reply text={node.result} /></details>}
    <div className="team-links"><Open session={node.session} title={node.title} />
      {node.project && <button type="button" className="button" onClick={() => nav.push({ kind: 'changes', project: node.project!, display: '' })}>Changes</button>}
    </div>
  </article>;
}

export function Orchestration() {
  const s4 = useS4();
  const online = useOnline();
  const supported = useClientState(s => s.welcome?.features.includes(api.FEATURE_TEAM)) && s4;
  const data = useFeed(supported ? { feed: 'orchestration' } : null, 'orchestration');
  const [filter, select] = useState<typeof filters[number]>('Overview');
  const nodes = data?.rows.filter(row => row.type === 'session') ?? [];
  const byHandle = new Map(nodes.flatMap(n => n.handle ? [[n.handle, n] as const] : []));
  const parents = new Map<Node, string>();
  const path: string[] = [];
  for (const node of nodes) {
    if (node.depth) parents.set(node, path[node.depth - 1]);
    path[node.depth] = node.title;
  }
  const results = filter === 'Results';
  const visible = data?.rows.filter(row => {
    if (filter === 'Overview') return true;
    if (row.type === 'session') return results ? !!(row.result || row.report) : risk(row);
    if (row.type === 'plan') return row.steps.some(step => results ? !!step.result : ['Failed', 'Interrupted', 'Blocked'].includes(step.state));
    return !results && row.type === 'interrupted';
  });
  return <div className="screen pushed team">
    <DetailHeader section="Agents" title={<h2>Orchestration</h2>}>
      <div className="team-tabs">{filters.map(f => <button type="button" key={f} aria-pressed={f === filter} onClick={() => select(f)}>{f}</button>)}</div>
    </DetailHeader>
    <div className="body" key={filter}><StaleBanner />
      {!data ? <Empty title={!online ? 'Connect to see orchestration' : supported ? 'Loading plans…' : 'Update OmpDeck on the desktop'} /> : <>
        <div className="team-totals">{[[nodes.filter(n => n.depth).length, 'Children'], [nodes.filter(n => n.live && n.status.state === 'busy').length, 'Working'], [nodes.filter(risk).length, 'At risk']].map(([n, label]) => <div key={label}><b>{n}</b><small>{label}</small></div>)}</div>
        {data.truncated && <p className="warn">Partial snapshot. Some plans or sessions did not fit.</p>}
        {!visible?.length && <Empty title={results ? 'No results yet' : filter === 'Risks' ? 'No reported risks' : 'No linked sessions or plans yet'} />}
        {visible?.map((row, index) => {
          switch (row.type) {
            case 'session': return <Child key={`node:${row.handle ?? row.session ?? index}`} node={row} parent={parents.get(row)} results={results} />;
            case 'interrupted': return <article className="card team-node" key={`interrupted:${index}`}><b className="danger-text">Finish interrupted</b>{row.display}<p>{row.reason}</p></article>;
            case 'watch': return <article className="card team-node" key={`watch:${row.id}`}><small>{row.background ? 'Background watch' : 'Watching'} · {row.next ? 'Next turn' : 'Current turn'}</small><b>{row.watcher} → {row.watched}</b><Open session={row.session} title={row.watched} /></article>;
            case 'plan': return <article className="card team-node" key={`plan:${row.id}`}>
              <div className="team-line"><b>Fan-out plan</b><small>{row.steps.filter(t => t.state === 'Succeeded').length} of {row.steps.length} complete</small></div>
              {row.steps.map((t, i) => {
                const child = t.handle && byHandle.get(t.handle);
                return <div className="team-step" key={i}><span className="team-number">{i + 1}</span><div>
                  <div className="team-line"><b>{t.title}</b><span className="chip" data-state={t.state}>{t.state}</span></div>
                  {!!t.after.length && <small>After {t.after.map(n => `#${n} ${row.steps[n - 1]?.title ?? ''}`).join(' · ')}</small>}
                  {(t.result || child) && <details open={results}><summary>{t.result ? 'Step result' : 'Child session'}</summary>
                    {t.result ? <Reply text={t.result} literal={t.state !== 'Succeeded'} /> :
                      child && (child.report ? <Report text={child.report} /> : child.result ? <Reply text={child.result} /> : <p>{child.title}</p>)}
                    {child && <Open session={child.session} title={child.title} />}
                  </details>}
                </div></div>;
              })}
              <Open session={row.opener} title="Parent session" />
            </article>;
          }
        })}
      </>}
    </div>
  </div>;
}
