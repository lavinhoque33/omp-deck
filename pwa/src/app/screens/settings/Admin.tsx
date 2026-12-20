import { useState } from 'react';
import { api } from '../../../remote/index.ts';
import { perform, succeeded } from '../../ui/format.ts';
import { useClient, useClientState, useFeed, useOnline } from '../../ui/hooks.ts';
import { Card, ConfirmSheet, Empty, KeyValues } from '../../ui/kit.tsx';
import { ask, ReadOnlyNote, SectionScreen, useManage } from './common.tsx';
import { when } from './logic.ts';

export function useAdminSupport() {
  return useClientState(s => s.welcome?.features.includes(api.FEATURE_ADMIN) === true && s.welcome.features.includes(api.FEATURE_S4));
}

function useAdmin() {
  const supported = useAdminSupport();
  return useFeed(supported ? { feed: 'admin' } : null, 'admin');
}

export function GatewayDiagnostics() {
  const admin = useAdmin();
  const client = useClient();
  const online = useOnline();
  const [pending, setPending] = useState(false);
  const [delay, setDelay] = useState<number | null>(null);
  if (!admin) return null;
  async function ping() {
    setPending(true);
    const start = performance.now();
    const reply = await ask(client, { op: 'ping' }, 'Gateway check');
    setDelay(reply?.type === 'pong' ? Math.round(performance.now() - start) : null);
    setPending(false);
  }
  return <Card title="Gateway diagnostics">
    <KeyValues rows={[
      ['omp', admin.omp_found ? 'Detected' : 'Not found'],
      ['Live control', admin.live_control ? 'Available' : 'Unavailable'],
      ['Desktop clients', String(admin.gui_clients)],
      ['Active jobs', String(admin.jobs)],
      ['Memory', admin.low_memory ? 'Low' : 'Normal'],
      delay !== null ? ['Last round trip', `${delay} ms`] : null,
    ]} />
    <button className="button block spaced" type="button" disabled={!online || pending} onClick={() => void ping()}>
      {pending ? 'Checking…' : 'Ping gateway'}
    </button>
  </Card>;
}

export function StorageSection() {
  const supported = useAdminSupport();
  const online = useOnline();
  const admin = useAdmin();
  return <SectionScreen title="Attachment storage">
    {admin ? <Quota key={admin.quota_gib} saved={admin.quota_gib} />
      : <Empty title={!online ? 'Connect to see storage settings' : supported ? 'Loading storage settings…' : 'Update OmpDeck on the desktop'} />}
  </SectionScreen>;
}

function Quota({ saved }: { saved: number }) {
  const client = useClient();
  const manage = useManage();
  const online = useOnline();
  const [draft, setDraft] = useState(String(saved));
  const [saving, setSaving] = useState(false);
  const gib = Number(draft);
  const valid = /^\d+$/.test(draft) && gib >= 1 && gib <= 100;
  const disabled = !manage || saving || !valid || gib === saved;
  async function save() {
    if (disabled) return;
    setSaving(true);
    await perform(client, { op: 'attachment_quota', gib }, 'Change attachment quota', 'Attachment quota saved on desktop.');
    setSaving(false);
  }
  return <>
    {online && !manage && <ReadOnlyNote need="manage" />}
    <Card title="Mobile uploads" aside={<span className="chip">{saved} GiB</span>}>
      <p className="muted small note">Each paired phone gets this much space on the connected desktop. Local desktop attachments have a separate limit.</p>
      <form className="set-row limit-editor" onSubmit={event => { event.preventDefault(); void save(); }}>
        <label htmlFor="quota-gib" className="grow"><b>Quota per phone</b><small>1–100 GiB</small></label>
        <input id="quota-gib" aria-label="Quota per phone" className="input mono" inputMode="numeric" aria-invalid={!valid}
          value={draft} disabled={!manage || saving} onChange={event => setDraft(event.target.value)} />
        {!valid && <span className="field-error">Enter a whole number from 1 to 100.</span>}
        {draft !== String(saved) && <div className="buttons">
          <button type="button" className="button" disabled={saving} onClick={() => setDraft(String(saved))}>Cancel</button>
          <button className="button primary" disabled={disabled}>{saving ? 'Saving…' : 'Save'}</button>
        </div>}
      </form>
      <p className="muted small note">Lowering the limit does not delete files. Future uploads may remove attachments at least 30 days old to make room.</p>
    </Card>
  </>;
}

export function DestinationControl({ destination, busy }: { destination: api.BackupDestinationView; busy: boolean }) {
  const admin = useAdmin();
  const manage = useManage();
  const client = useClient();
  const [confirm, setConfirm] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  if (!admin || admin.using_server !== (destination.kind !== 'drive')) return null;
  const { alternative, using_server, server, drive_signed_in } = admin;
  const label = using_server ? 'Google Drive' : server;
  const disabled = !manage || busy || admin.job !== null || saving;
  async function change(target: string) {
    setConfirm(null);
    setSaving(true);
    await perform(client, { op: 'backup_destination', target }, 'Switch backup destination', 'Backup destination changed.');
    setSaving(false);
  }
  return <Card title="Switch destination">
    <KeyValues rows={[
      ['Google Drive', !admin.drive_available ? 'Unavailable' : drive_signed_in ? 'Signed in' : 'Sign-in required'],
      ['Saved server', server ?? 'Not configured'],
    ]} />
    {alternative && label ? <button type="button" className="button block spaced" disabled={disabled} onClick={() => setConfirm(alternative)}>
      {using_server ? 'Use Google Drive' : 'Use saved server'}
    </button> : <p className="muted small note">Configure {using_server ? 'Google Drive' : 'a server'} in Settings → Backup on the desktop.</p>}
    {alternative && confirm === alternative && <ConfirmSheet title="Switch backup destination?"
      message="Future settings and project backups will use this destination. Existing backups stay where they are."
      facts={[['From', destination.label], ['To', using_server && !drive_signed_in ? 'Google Drive · sign in on desktop' : label]]}
      confirm="Switch" disabled={disabled} onCancel={() => setConfirm(null)} onConfirm={() => void change(alternative)} />}
  </Card>;
}

export function BackupJob() {
  const job = useAdmin()?.job;
  return job ? <Job key={job.id} job={job} /> : null;
}

function Job({ job }: { job: api.BackupJobView }) {
  const manage = useManage();
  const client = useClient();
  const [confirm, setConfirm] = useState(false);
  const [pending, setPending] = useState(false);
  const disabled = !manage || pending || job.cancelling || !job.cancellable;
  async function cancel() {
    setConfirm(false);
    setPending(true);
    const result = await perform(client, { op: 'backup_cancel', job: job.id }, 'Cancel backup job', 'Cancellation requested.');
    if (!succeeded(result)) setPending(false);
  }
  return <Card title="Backup activity" aside={<span className="chip warn">{job.cancelling || pending ? 'Stopping' : 'Running'}</span>}>
    <b>{job.label}</b><p className="muted small note">Started {when(job.started_unix_ms)}</p>
    {job.cancellable ? <button type="button" className="button danger block spaced" disabled={disabled} onClick={() => setConfirm(true)}>Cancel job</button>
      : <p className="muted small note">This operation cannot be stopped.</p>}
    {confirm && <ConfirmSheet title="Cancel this job?" message="The desktop will stop at the next safe point. Completed work is not undone."
      facts={[['Job', job.label], ['Started', when(job.started_unix_ms)]]} confirm="Stop job" disabled={disabled}
      onCancel={() => setConfirm(false)} onConfirm={() => void cancel()} />}
  </Card>;
}
