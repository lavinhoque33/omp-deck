import { type ButtonHTMLAttributes, type ReactNode, type Ref, useState } from 'react';
import type { api } from '../../../remote/index.ts';
import { useNav } from '../../nav.ts';
import { dollars, perform, shortModel, statusLabel, tokens } from '../../ui/format.ts';
import { useCan, useClient, useClientState } from '../../ui/hooks.ts';
import { ConfirmSheet, Sheet } from '../../ui/kit.tsx';
import { ProgressLine } from '../../ui/progress.tsx';
import { progressSummary } from '../../ui/progress-model.ts';
import { SessionProse } from '../../ui/SessionProse.tsx';
import { InlineProse } from '../../ui/Prose.tsx';
import { isLiteralResult } from '../../transcript/prose.ts';
import { findModel } from '../Conversation.tsx';
import { projectLabel } from './SessionFocus.tsx';

export interface ParentSession {
  key: string;
  session: string;
  live: api.LiveSession;
  card: api.Card | undefined;
}

export function ParentModel({ parent }: { parent: ParentSession }): ReactNode {
  const { live, card } = parent;
  return <>{projectLabel(live.display)} · {shortModel(card?.model ?? live.model)}{card?.thinking && ` · ${card.thinking}`}</>;
}

export function AgentParent({ parent, gestures, content, onDetails }: {
  parent: ParentSession;
  gestures: ButtonHTMLAttributes<HTMLButtonElement>;
  content: Ref<HTMLSpanElement>;
  onDetails: () => void;
}): ReactNode {
  const { live, card, session } = parent;
  const nav = useNav();
  const models = useClientState(state => state.models);
  const window = findModel(models?.models, card?.model ?? live.model)?.context_window;
  const used = card?.context_tokens;
  const percent = used != null && window && window > 0 ? Math.min(100, Math.round(100 * used / window)) : null;
  const git = card?.git;
  const changed = git ? git.staged + git.unstaged + git.untracked : 0;
  const progress = live.progress && progressSummary(live.progress);
  const title = live.title ?? live.label;
  return (
    <div className={`focus-card parent-card${live.status.state === 'attention' ? ' needs-input' : ''}`}>
      <button type="button" className="focus-open" {...gestures}>
        <span className="focus-content" ref={content}>
          <span className="focus-status">
            <svg viewBox="0 0 24 24" width="18" height="18" stroke="currentColor" fill="none" strokeWidth="2" aria-hidden="true"><path d="M1 12h5l4-9 5 18 3-9h5" /></svg>
            {statusLabel(live)}
          </span>
          <strong>{title}</strong>
          <span className="focus-meta"><ParentModel parent={parent} /></span>
          <span className="agent-usage">
            <span>{percent !== null && <span className="context-bar"><i style={{ width: `${percent}%` }} /></span>}
              {percent !== null ? `${percent}%` : used != null ? tokens(used) : '—'} context</span>
            {progress?.hasTasks && <span>{progress.completed}/{progress.total} tasks</span>}
            {card?.cost != null && <span className="agent-cost">{dollars(card.cost)}</span>}
          </span>
        </span>
      </button>
      <button type="button" className="focus-menu" aria-label="Session details" onClick={onDetails}>⋯</button>
      <div className="parent-actions">
        <button type="button" onClick={() => nav.push({ kind: 'conversation', session, liveKey: live.live.key, title })}>
          <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true"><path d="M21 13a5 5 0 0 1-5 5H9l-6 4V8a5 5 0 0 1 5-5h8a5 5 0 0 1 5 5Z" /></svg>Chat
        </button>
        <button type="button" onClick={() => nav.push({ kind: 'terminal', liveKey: live.live.key, title })}>
          <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true"><path d="m4 5 7 7-7 7m9 0h7" /></svg>Terminal
        </button>
        {changed > 0 && live.project !== null && <button type="button" className="parent-changes"
          onClick={() => nav.push({ kind: 'changes', project: live.project ?? '', display: live.display })}>
          {changed} {changed === 1 ? 'file' : 'files'} ›
        </button>}
      </div>
    </div>
  );
}

export function ParentDetails({ parent, onClose }: { parent: ParentSession; onClose: () => void }): ReactNode {
  const { live, card, session } = parent;
  const client = useClient();
  const can = useCan();
  const [expanded, setExpanded] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const reply = { op: 'last_reply', session } as const;
  const interrupt = { op: 'interrupt', live: live.live } as const;
  const title = live.title ?? live.label;
  const working = live.busy || live.status.state === 'busy';
  if (confirm && working) return <ConfirmSheet title={`Interrupt ${title}?`} message="Stop the current turn and keep the session open."
    facts={[[ 'Session', title ]]} confirm="Interrupt" busy={busy} disabled={!can(interrupt)}
    onCancel={() => setConfirm(false)} onConfirm={() => {
      setBusy(true);
      void perform(client, interrupt, `Interrupt “${title}”`).then(() => {
        setBusy(false);
        setConfirm(false);
      });
    }} />;
  return (
    <Sheet title={title} onClose={onClose}>
      <div className="parent-details">
        <ParentModel parent={parent} />
        {card && <p className="muted">↑ {tokens(card.input_tokens)} input · ↓ {tokens(card.output_tokens)} output</p>}
        {card?.git && <p>Branch · {card.git.branch}</p>}
        <ProgressLine progress={live.progress} />
        {card?.last_turn_failed && <p className="agent-error">Last turn failed</p>}
        {card?.last_reply && <>
          <button type="button" className="reply-toggle" aria-expanded={expanded} disabled={!can(reply)}
            onClick={() => setExpanded(!expanded)}>Latest reply {expanded ? '⌄' : '›'}</button>
          {expanded ? <SessionProse key={card.last_reply} source={reply} fallback={card.last_reply} /> :
            <p className={card.last_turn_failed ? 'warn' : ''}>
              {isLiteralResult(card.last_reply) ? card.last_reply : <InlineProse text={card.last_reply} />}
            </p>}
        </>}
        {working && <button type="button" className="button danger" disabled={!can(interrupt) || busy}
          onClick={() => setConfirm(true)}>Interrupt</button>}
      </div>
    </Sheet>
  );
}
