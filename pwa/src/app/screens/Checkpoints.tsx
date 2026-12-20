import { useState } from 'react';
import { api } from '../../remote/index.ts';
import { DetailHeader } from '../ui/DetailHeader.tsx';
import { InlineProse } from '../ui/Prose.tsx';
import { age, perform } from '../ui/format.ts';
import { useClient, useClientState, useFeed, useLiveFor, useNow, useOnline } from '../ui/hooks.ts';
import { ConfirmSheet, Empty, Sheet, StaleBanner, useS4 } from '../ui/kit.tsx';
import { doneResult } from './fleet/common.ts';
import { ask, useManage } from './settings/common.tsx';
import '../../styles/recovery.css';

type Review = Extract<api.Resp, { type: 'checkpoint_preview' }> & { seq: number; target: api.LiveRef | null };
type Restored = Extract<api.DoneView, { type: 'checkpoint_restored' }>;

export function Checkpoints({ session, title }: { session: string; title: string }) {
  const client = useClient();
  const s4 = useS4();
  const feature = useClientState(s => s.welcome?.features.includes(api.FEATURE_RECOVERY));
  const feed = useFeed(s4 && feature ? { feed: 'checkpoints', session } : null, 'checkpoints');
  const live = useLiveFor(session);
  const now = useNow();
  const online = useOnline();
  const manage = useManage();
  const [review, show] = useState<Review | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [result, report] = useState<Restored | null>(null);
  const preview = async (seq: number) => {
    setBusy(true);
    const r = await ask(client, { op: 'checkpoint_preview', session, seq }, 'Preview checkpoint');
    if (r?.type === 'checkpoint_preview') show({ ...r, seq, target: live?.live ?? null });
    setBusy(false);
  };
  const reason = !online ? 'Reconnect to restore files.' : !manage ? 'Manage permission is required to restore.' :
    !live?.live_control ? 'Resume the session on the desktop to restore.' : live.activity !== 'idle' || live.busy ? 'Wait for this session to become idle.' :
    review && (review.target?.key !== live.live.key || review.target.generation !== live.live.generation) ? 'Session restarted. Preview again.' :
    review?.truncated ? 'Preview incomplete. Review this rollback on the desktop.' : null;
  const restore = async () => {
    if (busy || reason || !review?.target || !review.total) return;
    setBusy(true);
    const done = doneResult(await perform(client, { op: 'checkpoint_restore', session, live: review.target, seq: review.seq, preview: review.preview }, 'Restore files'));
    setBusy(false);
    setConfirm(false);
    show(null);
    report(done?.type === 'checkpoint_restored' ? done : null);
  };
  return <div className="screen pushed recovery">
    <DetailHeader section="Conversation" title={<h2>Checkpoints</h2>} />
    <div className="body">
      <StaleBanner />
      {!s4 || !feature ? <Empty title={online ? 'Update OmpDeck on the desktop' : 'Connect to see checkpoints'} /> : !feed ? <Empty title="Loading checkpoints…" /> : feed.error ? <Empty title={feed.error} /> : <>
        <section className="recovery-intro"><strong>{title}</strong><small>{feed.repo ?? 'No Git repository'}</small>
          <p>Restore files without rewinding the conversation. Review changes before anything is replaced.</p></section>
        {result && <section className="recovery-card card" role="status"><strong>Restored {result.changed} {result.changed === 1 ? 'file' : 'files'}</strong>
          {result.safety !== null ? <button className="button" onClick={() => void preview(result.safety!)} disabled={busy || !online}>Review safety checkpoint #{result.safety}</button> : <small>The previous files already matched the latest checkpoint.</small>}</section>}
        {!feed.items.length && <Empty title="No checkpoints for this session" />}
        {feed.items.map(item => <button className="card recovery-card point" key={item.seq} onClick={() => void preview(item.seq)} disabled={busy || !online}>
          <span className="recovery-line"><b>{item.safety ? 'Safety copy' : 'Checkpoint'} #{item.seq}</b><small>{age(item.at_unix_ms, now)}</small></span>
          <strong>{item.prompt ? <InlineProse text={item.prompt} /> : 'Before agent edits'}</strong><span className="accent">Preview changes →</span>
        </button>)}
        {feed.truncated && <small>Showing recent checkpoints only.</small>}
      </>}
    </div>
    {review && (confirm ? <ConfirmSheet title="Restore files?" message="This replaces working files and removes new, nonignored files. A safety copy is saved first unless the latest checkpoint already matches. Chat, staged changes and ignored files stay intact."
      facts={[["Repository", feed?.repo], ["Checkpoint", `#${review.seq}`], ["Files", review.total]]} confirm="Restore files" busy={busy} disabled={!!reason} onCancel={() => setConfirm(false)} onConfirm={() => void restore()} /> :
      <Sheet title={`Checkpoint #${review.seq}`} onClose={() => show(null)}>
        <div className="recovery-review"><strong>{review.total ? `${review.total} ${review.total === 1 ? 'file' : 'files'} changed since capture` : 'Files already match'}</strong>
          {!!review.total && <small>Counts show edits since the checkpoint. Restoring reverses them.</small>}
          {review.files.map(file => <div className="recovery-file" key={file.path}><code>{file.old_path && `${file.old_path} → `}{file.path}</code>
            <div className="recovery-line"><small>{({ A: 'Will remove', D: 'Will recover', R: 'Will rename back' } as Record<string, string>)[file.status] ?? 'Will restore'}</small>
              <code>{file.added === null ? 'Binary' : `+${file.added} −${file.removed}`}</code></div></div>)}
          {reason && <p className="warn">{reason}</p>}
          <button className="button primary" disabled={!!reason || !review.total} onClick={() => setConfirm(true)}>Review rollback</button>
        </div>
      </Sheet>)}
  </div>;
}
