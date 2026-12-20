import { useState } from 'react';
import { api } from '../../../remote/index.ts';
import { perform, succeeded } from '../../ui/format.ts';
import { useClient, useClientState, useFeed, useOnline } from '../../ui/hooks.ts';
import { Card, ConfirmSheet, Empty, KeyValues } from '../../ui/kit.tsx';
import { ReadOnlyNote, SectionScreen, ToggleRow, useManage } from './common.tsx';
import { INTERVAL_LABEL } from './logic.ts';

type Workspace = Extract<api.FeedValue, { feed: 'workspace' }>;
type Limit = keyof api.MemoryLimits;
type Option = readonly [api.WorkspaceSwitch, string, string];
const groups: readonly [string, readonly Option[]][] = [
  ['Sessions', [
    ['open_session', 'Open sessions', 'Start sessions in a tab, split or separate worktree.'],
    ['fan_out', 'Fan out tasks', 'Start up to eight parallel sessions at once.'],
    ['sessions', 'List sessions', 'Read open sessions, folders, models and last replies.'],
    ['watch_session', 'Watch any session', 'Wait for another session and read its reply.'],
    ['send_prompt', 'Send follow-up prompts', 'Start another turn in a session the agent opened.'],
    ['wait_session', 'Wait for replies', 'Collect replies from sessions the agent opened.'],
    ['answer_question', 'Answer delegated questions', 'Answer questions or approve once or deny requests from sessions the agent opened.'],
  ]],
  ['Communication', [
    ['notify', 'Post notifications', 'Send messages to the desktop inbox.'],
    ['report', 'Report to parent', 'Send progress and completion reports to the opening session.'],
    ['message_session', 'Message other sessions', 'Send messages that can start turns in other sessions.'],
  ]],
  ['Changes and worktrees', [
    ['show_changes', 'Show changes', 'Open the Changes panel on the desktop.'],
    ['request_review', 'Request review', 'Ask for a review and wait for your comments.'],
    ['child_changes', 'Inspect child changes', 'Read changes and potential conflicts across child worktrees.'],
    ['finish_worktree', 'Finish worktrees', 'Ask child sessions to commit, merge and remove their worktrees.'],
    ['follow_worktree', 'Follow a worktree', 'Let agents choose which worktree the Git indicator shows.'],
    ['guess_worktree', 'Infer from commands', 'Follow directory changes until the agent names a worktree. Applies immediately.'],
  ]],
];
const checkpoints: Option = ['checkpoints', 'Automatic checkpoints', 'Snapshot the repository before the first agent edit in each turn, so you can roll back.'];
const profiles: Record<api.MemoryProfile, string> = {
  inherit: 'Use omp settings', performance: 'Performance', balanced: 'Balanced', saver: 'Memory saver', custom: 'Custom',
};
const limits: Record<Limit, [string, number, number, string]> = {
  agent_idle_secs: ['Idle subagent timer', 1, 86400, '0 disables the timer.'],
  max_idle_agents: ['Idle agent target', 1, 128, '0 allows unlimited idle agents.'],
  detached_secs: ['Park detached sessions', 30, 86400, '0 disables parking. Active work is skipped.'],
  cache_secs: ['Release hidden chats', 15, 3600, 'Free layout caches for hidden chats.'],
  trim_secs: ['Trim idle runtime', 15, 3600, '0 disables trimming. The next turn may start more slowly.'],
};
const limitKeys = Object.keys(limits) as Limit[];

export function useWorkspaceSupport() {
  return useClientState(state => state.welcome?.features.includes(api.FEATURE_WORKSPACE) === true);
}

function useWriter() {
  const client = useClient();
  const manage = useManage();
  const [saving, setSaving] = useState(false);
  const disabled = !manage || saving;
  async function save(change: api.WorkspaceChange, title: string) {
    if (disabled) return false;
    setSaving(true);
    try {
      return succeeded(await perform(client, { op: 'workspace_set', change }, `Change ${title}`, `${title} saved on desktop.`));
    } finally {
      setSaving(false);
    }
  }
  return { disabled, save, saving, manage };
}
interface Controls {
  data: Workspace;
  disabled: boolean;
  save: (change: api.WorkspaceChange, title: string) => Promise<boolean>;
}

function Flag({ controls, option }: { controls: Controls; option: Option }) {
  const [key, title, hint] = option;
  const on = controls.data.enabled.includes(key);
  const [confirm, setConfirm] = useState(false);
  const write = (next: boolean) => controls.save({ type: 'switch', key, on: next }, title);
  const sensitive = on ? key === 'checkpoints' : ['answer_question', 'finish_worktree', 'message_session'].includes(key);
  return <>
    <ToggleRow title={title} hint={hint} on={on} disabled={controls.disabled}
      onChange={next => sensitive ? setConfirm(true) : void write(next)} />
    {confirm && sensitive && <ConfirmSheet title={`${on ? 'Disable' : 'Allow'} ${title.toLowerCase()}?`}
      message={on ? 'New sessions will no longer create automatic rollback points before editing.' : hint}
      facts={[[ 'Applies to', 'Agents on the connected desktop' ]]} confirm={on ? 'Disable' : 'Allow'}
      disabled={controls.disabled} onCancel={() => setConfirm(false)} onConfirm={() => { setConfirm(false); void write(!on); }} />}
  </>;
}

function AgentCapabilities({ controls }: { controls: Controls }) {
  return <>
    <p className="muted small note">Tool and checkpoint changes apply to new or restarted sessions. They do not change this phone’s permissions.</p>
    <Card title="Recovery"><Flag option={checkpoints} controls={controls} /></Card>
    {groups.map(([title, options]) => <Card title={title} key={title}>
      {options.map(option => <Flag key={option[0]} option={option} controls={controls} />)}
    </Card>)}
  </>;
}

function LimitEditor({ name, controls }: { name: Limit; controls: Controls }) {
  const [label, min, max, hint] = limits[name];
  const [draft, setDraft] = useState<string | null>(null);
  const saved = controls.data.custom[name];
  const value = Number(draft);
  const valid = draft !== null && /^\d+$/.test(draft) && ((value === 0 && name !== 'cache_secs') || (value >= min && value <= max));
  const range = `${min}–${max}${name === 'max_idle_agents' ? '' : ' seconds'}`;
  return <form className="set-row limit-editor" onSubmit={async event => {
    event.preventDefault();
    if (valid && value !== saved && await controls.save({ type: 'limit', key: name, value }, label)) setDraft(null);
  }}>
    <label className="grow" htmlFor={name}><b>{label}</b><small>{range}. {hint}</small></label>
    <input id={name} className="input mono" inputMode="numeric" aria-label={label} value={draft ?? saved} disabled={controls.disabled}
      aria-invalid={draft !== null && !valid} onChange={event => setDraft(event.target.value)} />
    {draft !== null && <div className="buttons">
      <button className="button" type="button" onClick={() => setDraft(null)}>Cancel</button>
      <button className="button primary" disabled={controls.disabled || !valid || saved === value}>Save</button>
    </div>}
  </form>;
}

function display(name: Limit, value: number) {
  if (name === 'max_idle_agents') return value === 0 ? 'Unlimited' : `${value} idle`;
  if (!value) return 'Off';
  if (value % 3600 === 0) return `${value / 3600} h`;
  return value % 60 === 0 ? `${value / 60} min` : `${value} s`;
}

function Memory({ controls }: { controls: Controls }) {
  const { profile, effective, under_pressure } = controls.data;
  const inherit = profile === 'inherit';
  return <>
    <Card title="Desktop memory">
      <label className="set-row phone-choice"><b>Profile</b>
        <select aria-label="Memory profile" disabled={controls.disabled} value={profile} onChange={event =>
          void controls.save({ type: 'profile', profile: event.target.value as api.MemoryProfile }, 'Memory profile')}>
          {Object.entries(profiles).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
        </select>
      </label>
      {inherit && <Flag controls={controls} option={['inherit_parking', 'Park idle detached sessions', 'Park after five minutes without activity.']} />}
      <p className="muted small note">Parking ends an idle process. Reopening restores its conversation. Sessions doing live work are skipped.</p>
    </Card>
    <Card title="Effective limits" aside={under_pressure ? <span className="chip warn">Low memory</span> : null}>
      {inherit && <p className="muted small note">omp controls idle subagents.</p>}
      <KeyValues rows={limitKeys.filter(key => !inherit || (key !== 'agent_idle_secs' && key !== 'max_idle_agents'))
        .map(key => [limits[key][0], display(key, effective[key])] as const)} />
      {under_pressure && <p className="muted small note">The desktop temporarily tightens limits without changing saved values.</p>}
    </Card>
    {profile === 'custom' && <Card title="Custom limits">
      {limitKeys.map(name => <LimitEditor key={`${name}:${controls.data.custom[name]}`} controls={controls} name={name} />)}
      <Flag controls={controls} option={['pressure', 'Tighten under low memory', 'Shorten enabled limits when desktop RAM is low.']} />
    </Card>}
  </>;
}

export function WorkspaceSection({ section }: { section: 'capabilities' | 'memory' }) {
  const supported = useWorkspaceSupport();
  const data = useFeed(supported ? { feed: 'workspace' } : null, 'workspace');
  const online = useOnline();
  const writer = useWriter();
  const controls = data && { ...writer, data };
  return <SectionScreen title={section === 'memory' ? 'Memory management' : 'Agent capabilities'} aside={writer.saving && <span className="busy" />}>
    {online && !supported ? <Empty title="Update OmpDeck on the desktop">This gateway does not share workspace settings.</Empty>
      : !controls ? <Empty title={online ? 'Loading desktop settings…' : 'Connect to see desktop settings'} /> : <>
        {online && !writer.manage && <ReadOnlyNote need="manage" />}
        {section === 'memory' ? <Memory controls={controls} /> : <AgentCapabilities controls={controls} />}
      </>}
  </SectionScreen>;
}

export function AutomaticChecks() {
  const supported = useWorkspaceSupport();
  const data = useFeed(supported ? { feed: 'workspace' } : null, 'workspace');
  const writer = useWriter();
  if (!data) return null;
  const controls = { ...writer, data };
  return <Card title="Automatic checks" aside={writer.saving && <span className="busy" />}>
    <Flag controls={controls} option={['check_app', 'Check for OmpDeck updates', 'Check desktop releases at startup and every six hours.']} />
    <Flag controls={controls} option={['check_omp', 'Check for omp updates', 'Run the desktop update check every six hours. Nothing is installed automatically.']} />
  </Card>;
}

export function Schedule({ type, interval }: { type: 'backup' | 'sync'; interval: api.SyncInterval | undefined }) {
  const supported = useWorkspaceSupport();
  const writer = useWriter();
  const label = type === 'backup' ? 'Backup schedule' : 'Project sync schedule';
  if (!supported || !interval) return <span className="chip">{interval ? INTERVAL_LABEL[interval] : '—'}</span>;
  return <span className="phone-choice">
    <select aria-label={label} disabled={writer.disabled} value={interval}
      onChange={event => void writer.save({ type, interval: event.target.value as api.SyncInterval }, label)}>
      {Object.entries(INTERVAL_LABEL).map(([id, text]) => <option key={id} value={id}>{text}</option>)}
    </select>
  </span>;
}
