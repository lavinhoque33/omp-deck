import { useState } from 'react';
import { api } from '../../../remote/index.ts';
import { perform, succeeded } from '../../ui/format.ts';
import { useClient, useClientState, useFeed, useOnline } from '../../ui/hooks.ts';
import { ConfirmSheet, Empty, Sheet, useS4 } from '../../ui/kit.tsx';
import { ask, ReadOnlyNote, SectionScreen, useManage } from './common.tsx';
import '../../../styles/recovery.css';

type Account = api.AccountView;

export function Accounts() {
  const s4 = useS4();
  const feature = useClientState(s => s.welcome?.features.includes(api.FEATURE_RECOVERY));
  const online = useOnline();
  return <SectionScreen title="Accounts">
    {s4 && feature ? <Inventory /> : <Empty title={online ? 'Update OmpDeck on the desktop' : 'Connect to see accounts'} />}
  </SectionScreen>;
}

function Inventory() {
  const client = useClient();
  const manage = useManage();
  const online = useOnline();
  const feed = useFeed({ feed: 'accounts' }, 'accounts');
  const projects = useFeed({ feed: 'projects' }, 'projects');
  const [scope, select] = useState('');
  const [selected, choose] = useState<Account | null>(null);
  const [order, edit] = useState<Account[] | null>(null);
  const [busy, setBusy] = useState(false);
  const project = projects?.projects.find(p => p.id === scope);
  const rows = feed?.accounts ?? [];
  const routing = rows.filter(a => a.kind === 'routing');
  const saved = rows.filter(a => a.kind !== 'routing');
  const disabled = !manage || busy || !feed || feed.loading || !!feed.error;
  const refresh = () => {
    void ask(client, { op: 'accounts_refresh' }, 'Refresh accounts');
    void ask(client, { op: 'usage_refresh' }, 'Refresh routing');
  };
  const save = async (change: api.AccountChange) => {
    if (disabled) return;
    setBusy(true);
    const logout = change.type === 'logout';
    const result = await perform(client, { op: 'account_change', change }, logout ? 'Sign out' : 'Account routing', logout ? 'Signed out on desktop.' : 'Routing saved.');
    setBusy(false);
    if (succeeded(result)) {
      choose(null);
      edit(null);
      if (!logout) void ask(client, { op: 'usage_refresh' }, 'Refresh routing');
    }
  };
  const logout = selected?.kind === 'stored';
  return <div className="account-list">
    <div className="recovery-line"><strong>Desktop accounts</strong><button className="button" disabled={busy || !online || feed?.loading} onClick={refresh}>{feed?.loading ? 'Refreshing…' : 'Refresh'}</button></div>
    {online && !manage && <ReadOnlyNote need="manage" />}
    {feed?.error && <p className="warn">{feed.error}</p>}
    {feed?.truncated && <p className="warn">Some accounts are not shown.</p>}
    <small>Sign in on the desktop. Keys and login codes stay there.</small>
    {saved.map(a => <section className="card recovery-card" key={a.id}>
      <div className="recovery-line"><small>{a.provider} · {a.kind === 'external' ? 'External' : 'Saved'}</small>{a.active && <span className="chip">Active</span>}</div>
      <div className="recovery-line"><strong>{a.label}</strong>{a.kind === 'stored' && <button className="button" disabled={disabled || !a.manageable} onClick={() => choose(a)}>Sign out</button>}</div>
    </section>)}
    {feed && !feed.loading && !saved.length && <small>No saved credentials reported.</small>}
    <strong>OAuth routing</strong>
    <small>Preference is not a session pin. Eligibility and quota still apply. API keys use automatic routing.</small>
    <label className="field">Preference scope<select className="input" value={scope} onChange={e => select(e.target.value)}>
      <option value="">Everywhere</option>{projects?.projects.map(p => <option key={p.id} value={p.id}>{p.display}</option>)}
    </select></label>
    {scope && <small>Project preferences copy the current policy list into .omp/config.yml. Remove the override there to inherit future global changes.</small>}
    {Array.from(new Set(routing.map(a => a.provider)), provider => {
      const group = routing.filter(a => a.provider === provider);
      return <section key={provider} className="card recovery-card">
        <div className="recovery-line"><strong>{provider}</strong><small>Global order</small></div>
        {group.map((a, i) => <div className="recovery-file" key={a.id}>
          <strong>{i + 1}. {a.label}</strong>
          {a.metered && <small>Reserve {a.reserve === null ? 'inherited' : `${a.reserve}%`} · Reclaim {a.reclaim === null ? 'default' : `${a.reclaim}%`}</small>}
          <button className="button" disabled={disabled || !a.manageable || (!!scope && !project)} onClick={() => choose(a)}>{!a.manageable ? 'Ambiguous identity' : scope ? 'Prefer here' : 'Prefer everywhere'}</button>
        </div>)}
        {!scope && <button className="button primary" disabled={disabled || feed?.truncated || group.some(a => !a.manageable)} onClick={() => edit(group)}>Edit global order</button>}
      </section>;
    })}
    {feed && !feed.loading && !routing.length && <small>No OAuth routing data. Refresh to check again.</small>}
    {selected && <ConfirmSheet title={logout ? 'Sign out on desktop?' : 'Change preference?'}
      message={logout ? 'Remove this saved credential from the desktop. You may need to sign in there again.' : scope ? 'This writes account identifiers, not tokens, to .omp/config.yml. Review before sharing. The project stops inheriting global order changes.' : 'Prefer this account for projects without an override. Existing sessions may not switch.'}
      facts={[["Provider", selected.provider], ["Account", selected.label], ["Scope", logout ? 'Desktop' : scope ? project?.display : 'Everywhere']]}
      disabled={disabled || !rows.some(a => a.id === selected.id && a.manageable) || (!logout && !!scope && !project)} busy={busy} confirm={logout ? 'Sign out' : 'Save preference'} onCancel={() => choose(null)}
      onConfirm={() => void save(logout ? { type: 'logout', id: selected.id } : { type: 'prefer', id: selected.id, project: scope || null })} />}
    {order && <Order initial={order} disabled={disabled || feed?.truncated || order.some(a => !routing.some(b => b.id === a.id))} close={() => edit(null)} save={save} />}
  </div>;
}

function Order({ initial, disabled, close, save }: { initial: Account[]; disabled: boolean; close: () => void; save: (change: api.AccountChange) => Promise<void> }) {
  const [rows, set] = useState(initial);
  const valid = rows.every(a => [a.reserve, a.reclaim].every(n => n === null || (Number.isInteger(n) && n >= 0 && n <= 100))
    && (a.reclaim === null || a.reclaim > (a.reserve ?? 0)));
  const move = (i: number, j: number) => {
    const next = rows.slice();
    [next[i], next[j]] = [rows[j], rows[i]];
    set(next);
  };
  return <Sheet title="Global routing" onClose={close}><div className="recovery-review">
    <strong>{rows[0].provider} · highest priority first</strong><small>Blank percentages use defaults. Reserve holds capacity back; reclaim lets an account take priority again above the threshold.</small>
    {rows.map((a, i) => <section className="card recovery-card" key={a.id}><strong>{i + 1}. {a.label}</strong>
      <div className="buttons pair"><button className="button" disabled={!i} onClick={() => move(i, i - 1)}>Move up</button><button className="button" disabled={i + 1 === rows.length} onClick={() => move(i, i + 1)}>Move down</button></div>
      {a.metered && <div className="quota-fields">{(['reserve', 'reclaim'] as const).map(key => <label key={key} className="field">{key === 'reserve' ? 'Reserve %' : 'Reclaim %'}
        <input className="input" type="number" min="0" max="100" placeholder="Default" value={a[key] ?? ''} onChange={e => set(rows.map(b => b !== a ? b : { ...b, [key]: e.target.value === '' ? null : e.target.valueAsNumber }))} /></label>)}</div>}
    </section>)}
    {!valid && <p className="warn">Enter whole percentages from 0 to 100. Reclaim must exceed reserve.</p>}
    <button className="button primary" disabled={disabled || !valid} onClick={() => void save({ type: 'order', provider: rows[0].provider, rules: rows.map(({ id, reserve, reclaim }) => ({ id, reserve, reclaim })) })}>Save global order</button>
  </div></Sheet>;
}
