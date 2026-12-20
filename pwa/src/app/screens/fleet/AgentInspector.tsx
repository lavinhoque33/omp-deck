import { type ReactNode, useState } from 'react';
import type { api } from '../../../remote/index.ts';
import { useNav } from '../../nav.ts';
import { age, dollars, perform, shortModel, succeeded, tokens } from '../../ui/format.ts';
import { useCan, useClient, useNow } from '../../ui/hooks.ts';
import { ConfirmSheet, Sheet } from '../../ui/kit.tsx';
import { InlineProse } from '../../ui/Prose.tsx';

export type AgentDrafts = Map<string, { text: string }>;

export function AgentInspector({ agent, live, identity, drafts, onClose }: {
  agent: api.AgentView;
  live: api.LiveSession;
  identity: string;
  drafts: AgentDrafts;
  onClose: () => void;
}): ReactNode {
  const client = useClient();
  const nav = useNav();
  const can = useCan();
  const now = useNow();
  const [draft, setDraft] = useState(() => drafts.get(identity));
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const name = agent.label || agent.id;
  const control = live.live_control && live.status.state !== 'exited';
  const target = { live: live.live, agent: agent.id };
  const message = { op: 'agent_chat', ...target, text: draft?.text.trim() ?? '' } as const;
  const stop = { op: 'agent_kill', ...target } as const;
  const revive = { op: 'agent_revive', ...target } as const;
  const parked = agent.status === 'parked';
  const running = agent.status === 'running';
  const cost = agent.cost === null ? '—' : dollars(agent.cost);
  const last = agent.last_activity_unix_ms === null ? null : age(agent.last_activity_unix_ms, now);
  const run = async (op: api.Op, label: string, success: string) => {
    setBusy(true);
    const ok = succeeded(await perform(client, op, label, success));
    setBusy(false);
    return ok;
  };

  if (confirm && running) return (
    <ConfirmSheet title={`Stop ${name}?`} confirm="Stop agent" busy={busy} disabled={!control || !can(stop)}
      message="This subagent stops at once; its unfinished work is lost. The session and its other subagents keep running."
      facts={[
        ['Subagent', agent.id], ['Session', live.title ?? live.label],
        ['Spent', agent.cost === null ? `${tokens(agent.tokens)} tokens` : cost],
      ]}
      onCancel={() => setConfirm(false)}
      onConfirm={() => void run(stop, `Stop ${name}`, `${name} stopped.`).then(() => setConfirm(false))} />
  );

  return (
    <Sheet title={`${live.title ?? live.label} › ${agent.id}`} onClose={onClose}>
      <div className="agent-panel">
        <h4>{agent.label ? <InlineProse text={agent.label} /> : agent.id}</h4>
        <div className="agent-spec">
          {agent.agent && <span>{agent.agent} · </span>}{shortModel(agent.model)}
          {agent.thinking && <span className="agent-effort">{agent.thinking} thinking</span>}
        </div>
        <dl className="agent-metrics">
          <div><dt>Tokens</dt><dd>{tokens(agent.tokens)}</dd></div>
          <div><dt>Cost</dt><dd>{cost}</dd></div>
          <div><dt>Requests</dt><dd>{agent.requests}</dd></div>
          <div><dt>Tools</dt><dd>{agent.tool_calls}</dd></div>
        </dl>
        <div className="line spread">
          <span className={`agent-status s-${agent.status}`}>{agent.status}</span>
          {last && <span className="agent-time">Active {last === 'now' ? 'now' : `${last} ago`}</span>}
        </div>
        {agent.current && <p>{agent.current_intent ? <InlineProse text={agent.current} /> : agent.current}</p>}
        {agent.error && <p className="agent-error">{agent.error}</p>}
        <div className="line spread inspector-actions">
          <button type="button" onClick={() => {
            if (live.session !== null) nav.push({ kind: 'subagent', session: live.session, agent: agent.id });
          }}>Transcript <span aria-hidden="true">↗</span></button>
          {parked && <button type="button" disabled={busy || !control || !can(revive)}
            onClick={() => void run(revive, `Revive ${name}`, `${name} revived.`)}>Revive</button>}
          {running && <button type="button" className="warn" disabled={busy || !control || !can(stop)}
            onClick={() => setConfirm(true)}>Stop agent</button>}
        </div>
        <form className="agent-chat" onSubmit={event => {
          event.preventDefault();
          if (!message.text || !control || !can(message) || busy) return;
          void run(message, `Message ${name}`, `Sent to ${name}.`).then(ok => {
            // Editing while the request is pending must not clear the replacement draft.
            if (ok && drafts.get(identity) === draft) {
              drafts.delete(identity);
              setDraft(undefined);
            }
          });
        }}>
          <textarea rows={2} aria-label={`Message ${name}`} value={draft?.text ?? ''}
            placeholder={parked ? 'Message to revive…' : running ? `Steer ${agent.id}…` : `Prompt ${agent.id}…`}
            onChange={event => {
              const next = event.target.value ? { text: event.target.value } : undefined;
              if (next) drafts.set(identity, next);
              else drafts.delete(identity);
              setDraft(next);
            }} />
          <div className="line spread">
            <span>{control ? 'Message this subagent' : 'Needs control of the running session.'}</span>
            <button type="submit" className="button primary" aria-label="Send" disabled={busy || !control || !message.text || !can(message)}>↑</button>
          </div>
        </form>
      </div>
    </Sheet>
  );
}
