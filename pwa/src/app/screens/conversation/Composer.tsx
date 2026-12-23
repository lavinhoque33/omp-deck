// The conversation composer: `compose` in send (idle), steer / follow-up (busy) or insert (any)
// mode, following busy/idle by itself; attachments from files or the camera, uploaded in chunks
// with progress chips; interrupt while busy; the context meter chip. A desktop without slice 4
// gets the v1 composer (prompt while idle, no attachments).

import { type ReactNode, useEffect, useLayoutEffect, useReducer, useRef, useState } from 'react';
import type { api } from '../../../remote/index.ts';
import { ClientError, composerDraftKey } from '../../client.ts';
import { upload } from '../../transfer.ts';
import { UNOBSERVED_TEXT, describeDelivery, perform, succeeded } from '../../ui/format.ts';
import { useCan, useClient, useClientState } from '../../ui/hooks.ts';
import { DraftRecoveryBar, useEditorDraft } from '../../ui/draft.tsx';
import { LiveAudio } from './LiveAudio.tsx';
import { QuickReplies } from './QuickReplies.tsx';
import { ConfirmSheet, useS4 } from '../../ui/kit.tsx';
import { usePreferences } from '../../preferences.ts';
import {
  type Attachment,
  MODE_HINT,
  MODE_LABEL,
  type SessionPhase,
  attachProblem,
  attachmentsReducer,
  composeProblem,
  etaText,
  fileSize,
  followMode,
  modesFor,
  phaseOf,
  progress,
  uploadIds,
} from './compose.ts';

const MODE_PATH: Record<api.ComposeMode, string> = {
  send: 'M12 20V4m-7 7 7-7 7 7',
  steer: 'M13 2 4 14h7l-1 8 10-13h-8z',
  follow_up: 'M20 5v9H4m6-6-6 6 6 6',
  insert: 'M3 12h13m-6-6 6 6-6 6M20 4v16',
};

function ComposerIcon({ path }: { path: string }): ReactNode {
  return (
    <svg aria-hidden="true" width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
      <path d={path} />
    </svg>
  );
}

function uploadError(error: unknown): string {
  if (error instanceof ClientError && error.api?.code === 'too_large') return 'Over the desktop’s attachment quota';
  if (error instanceof Error) return error.message;
  return String(error);
}

export function Composer({
  live,
  busy,
  share,
  reply,
  onMeter,
  onUploads,
}: {
  live: api.LiveSession;
  busy: boolean;
  share: number | null;
  /** The text the conversation ends with, when omp spoke last. */
  reply: string | null;
  onMeter: () => void;
  onUploads: (present: boolean) => void;
}): ReactNode {
  const client = useClient();
  const can = useCan();
  const s4 = useS4();
  const phase: SessionPhase = phaseOf(live);
  const prefs = usePreferences();
  const busyDefault = prefs.busy === 'Steer' ? 'steer' : 'follow_up';
  const [mode, setMode] = useState<api.ComposeMode>(phase === 'busy' ? busyDefault : 'send');
  const [confirming, setConfirming] = useState(false);
  const lastPhase = useRef(phase);
  const draftKey = composerDraftKey(live.live);
  const epoch = useClientState((state) => state.welcome?.epoch ?? null);
  // Identity, not text equality, fences a send from clearing a draft edited while it was in flight.
  const draft = useClientState((state) => state.composerDrafts.get(draftKey));
  const text = draft?.text ?? '';
  const recovery = useEditorDraft(live);
  /** The phone interrupted this turn: omp may have restored the prompt into its desktop editor. */
  const [interrupted, setInterrupted] = useState(false);
  const [sending, setSending] = useState(false);
  const [outcome, setOutcome] = useState<{ text: string; tone: 'ok' | 'warn' } | null>(null);
  const [localAttachments, dispatch] = useReducer(attachmentsReducer, []);
  // Unlike text drafts, local files are owned by this mounted composer.
  const hasUploads = localAttachments.length > 0;
  useLayoutEffect(() => {
    onUploads(hasUploads);
    return () => onUploads(false);
  }, [hasUploads, onUploads]);
  const recovered = draft?.images;
  const attachments: readonly Attachment[] = recovered?.length ? [
    ...recovered.map((image, i): Attachment => ({ ...image, id: -i - 1, sent: image.size, status: 'done', error: null })),
    ...localAttachments,
  ] : localAttachments;
  const aborts = useRef(new Map<number, AbortController>());
  const nextId = useRef(1);
  const area = useRef<HTMLTextAreaElement>(null);
  const liveIdentity = `${live.live.generation}:${live.live.key}`;
  const files = useRef<HTMLInputElement>(null);
  const camera = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const previous = lastPhase.current;
    setMode(current => followMode(current, previous, phase, busyDefault));
    lastPhase.current = phase;
    if (phase !== 'busy') setConfirming(false);
  }, [phase, busyDefault, liveIdentity]);

  useEffect(() => {
    if (prefs.drafts) return;
    const ref = live.live;
    return () => { client.setComposerDraft(ref, '', epoch, []); };
  }, [client, liveIdentity, epoch, prefs.drafts]);

  // An interrupt offer belongs to the session it was made for.
  useEffect(() => {
    setInterrupted(false);
    setConfirming(false);
  }, [liveIdentity]);

  // The offer has done its job once a copy answered (the result note takes its place).
  const copyNote = recovery.note;
  useEffect(() => {
    if (copyNote !== null) setInterrupted(false);
  }, [copyNote]);

  const interrupt = async () => {
    const view = await perform(client, { op: 'interrupt', live: live.live }, 'Interrupt');
    if (succeeded(view)) setInterrupted(true);
  };

  // Cancel uploads still running when the composer goes away.
  useEffect(() => () => aborts.current.forEach((controller) => controller.abort()), []);

  useLayoutEffect(() => {
    const element = area.current;
    if (element === null) return;
    element.style.height = 'auto';
    element.style.height = `${Math.min(element.scrollHeight, 140)}px`;
  }, [text]);

  // Keyboard suggestions and upload chips can shrink the editor without changing its text.
  // Follow the final line only while typing there; don't pull a mid-draft edit to the end.
  useLayoutEffect(() => {
    const element = area.current;
    if (!element) return;
    const observer = new ResizeObserver(() => {
      if (element === document.activeElement && element.selectionStart === element.value.length) {
        element.scrollTop = element.scrollHeight;
      }
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  const modes = s4 ? modesFor(phase) : phase === 'idle' ? (['send'] as api.ComposeMode[]) : [];
  const effective: api.ComposeMode = modes.includes(mode) ? mode : (modes[0] ?? 'send');
  const op: api.Op = s4
    ? { op: 'compose', live: live.live, text, attachments: uploadIds(attachments), mode: effective }
    : { op: 'prompt', live: live.live, text };
  const problem = s4
    ? composeProblem(effective, phase, text, attachments)
    : phase !== 'idle'
      ? composeProblem('send', phase, text, attachments)
      : text.trim().length === 0
        ? 'Write a message first.'
        : null;
  const canSend = modes.length > 0 && problem === null && can(op) && !sending;

  const addFiles = (list: FileList | null) => {
    if (list === null) return;
    let current = attachments;
    for (const file of Array.from(list)) {
      const refusal = attachProblem(file, current);
      if (refusal !== null) {
        client.notify(refusal, 'warn');
        continue;
      }
      const id = nextId.current++;
      const attachment: Attachment = {
        id,
        name: file.name.length > 0 ? file.name : 'photo.jpg',
        mime: file.type.length > 0 ? file.type : 'application/octet-stream',
        size: file.size,
        status: 'uploading',
        sent: 0,
        upload: null,
        error: null,
      };
      current = attachmentsReducer(current, { type: 'add', attachment });
      dispatch({ type: 'add', attachment });
      const controller = new AbortController();
      aborts.current.set(id, controller);
      upload(client, file, { signal: controller.signal, onProgress: (sent, _total, eta) => dispatch({ type: 'progress', id, sent, eta }) }).then(
        (uploadId) => {
          aborts.current.delete(id);
          dispatch({ type: 'done', id, upload: uploadId });
        },
        (error: unknown) => {
          aborts.current.delete(id);
          if (controller.signal.aborted) return;
          dispatch({ type: 'failed', id, error: uploadError(error) });
        },
      );
    }
  };

  const remove = (entry: Attachment) => {
    aborts.current.get(entry.id)?.abort();
    aborts.current.delete(entry.id);
    if (entry.status === 'done' && entry.upload !== null) {
      client.request({ op: 'upload_cancel', upload: entry.upload }).catch(() => undefined);
    }
    if (entry.id < 0) {
      const latest = client.getState().composerDrafts.get(draftKey);
      client.setComposerDraft(live.live, latest?.text ?? '', epoch, latest?.images?.filter((image) => image.upload !== entry.upload) ?? []);
    } else {
      dispatch({ type: 'remove', id: entry.id });
    }
  };

  const send = async () => {
    if (!canSend) return;
    if (prefs.keyboard) area.current?.focus({ preventScroll: true });
    const sentText = text.trim();
    const submittedUploads = uploadIds(attachments);
    const label = s4 ? `${MODE_LABEL[effective]}${sentText.length > 0 ? ` “${sentText.slice(0, 40)}${sentText.length > 40 ? '…' : ''}”` : ''}` : 'Prompt';
    setSending(true);
    setOutcome(null);
    const view = await perform(
      client,
      s4 ? { op: 'compose', live: live.live, text: sentText, attachments: submittedUploads, mode: effective } : { op: 'prompt', live: live.live, text: sentText },
      label,
    );
    setSending(false);
    if (!succeeded(view)) {
      const early = view?.outcome?.state === 'done' ? view.outcome.result : null;
      if (early?.type === 'submitted' && early.delivery.state === 'unobserved') setOutcome({ text: UNOBSERVED_TEXT, tone: 'warn' });
      else if (view !== null) setOutcome({ text: `${label} did not go through.`, tone: 'warn' });
      return;
    }
    const result = view?.outcome?.state === 'done' ? view.outcome.result : null;
    const delivery = result?.type === 'submitted' ? result.delivery : null;
    // Only what was submitted goes: text typed and files attached during the send survive.
    const latest = client.getState().composerDrafts.get(draftKey);
    if (latest === draft || latest?.images?.some((image) => submittedUploads.includes(image.upload))) {
      client.setComposerDraft(live.live, latest === draft ? '' : latest?.text ?? '', epoch,
        latest?.images?.filter((image) => !submittedUploads.includes(image.upload)) ?? []);
    }
    dispatch({ type: 'remove_sent', uploads: submittedUploads });
    setInterrupted(false);
    setOutcome(
      delivery?.state === 'awaiting_confirm'
        ? { text: 'omp holds the draft: confirm it above.', tone: 'warn' }
        : delivery !== null && describeDelivery(delivery) !== null
          ? { text: describeDelivery(delivery) ?? '', tone: 'warn' }
          : {
              text: { send: 'Sent.', steer: 'Steered omp.', follow_up: 'Queued as a follow-up.', insert: 'Inserted into omp’s input.' }[effective],
              tone: 'ok',
            },
    );
  };

  const exited = phase === 'exited';
  const showOutcome = outcome !== null && (text.length === 0 || outcome.tone === 'warn');
  const hint = exited
    ? 'The session has exited.'
    : !s4 && busy
      ? 'omp is working: interrupt it, or wait to send.'
      : showOutcome
        ? outcome.text
        : phase === 'starting'
          ? 'omp is starting…'
          : phase === 'attention'
            ? 'omp waits for an answer.'
            : MODE_HINT[effective];

  return (
    <div className={`composer mode-${effective}`}>
      {phase === 'idle' && reply !== null && <QuickReplies key={`${liveIdentity}:${reply}`} live={live} reply={reply} />}
      <div className="compose-extras">
        {s4 && modes.length > 1 && (
          <div className="segmented compose-modes" role="radiogroup" aria-label="Send mode">
            {modes.map((entry) => (
              <button key={entry} type="button" role="radio" aria-checked={effective === entry} aria-pressed={effective === entry} onClick={() => setMode(entry)}>
                {MODE_LABEL[entry]}
              </button>
            ))}
          </div>
        )}
        {attachments.length > 0 && (
          <div className="attach-chips">
            {attachments.map((entry) => (
              <span key={entry.id} className={`attach-chip ${entry.status}`} title={entry.error ?? undefined}>
                <span className="attach-bar" style={{ width: `${Math.round(progress(entry) * 100)}%` }} aria-hidden="true" />
                <span className="attach-name">{entry.mime.startsWith('image/') ? '▣' : '▤'} {entry.name}</span>
                <small>
                  {entry.status === 'uploading'
                    ? `${Math.round(progress(entry) * 100)}% · ${fileSize(entry.size)}${etaText(entry.eta) === null ? '' : ` · ${etaText(entry.eta)}`}`
                    : entry.status === 'error'
                      ? (entry.error ?? 'failed')
                      : fileSize(entry.size)}
                </small>
                <button type="button" className="attach-x" onClick={() => remove(entry)} aria-label={`Remove ${entry.name}`}>
                  ✕
                </button>
              </span>
            ))}
          </div>
        )}
        <DraftRecoveryBar recovery={recovery} interrupted={interrupted} onDismissOffer={() => setInterrupted(false)} />
      </div>
      <textarea
        ref={area}
        className="compose-text"
        enterKeyHint={prefs.enter ? 'send' : 'enter'}
        onKeyDown={event => {
          if (!prefs.enter || event.key !== 'Enter' || event.shiftKey || event.nativeEvent.isComposing || event.keyCode === 229) return;
          event.preventDefault();
          if (!event.repeat) void send();
        }}
        rows={1}
        placeholder={effective === 'steer' ? 'Steer omp…' : effective === 'follow_up' ? 'Follow up after this turn…' : 'Message omp…'}
        value={text}
        onChange={(event) => {
          client.setComposerDraft(live.live, event.target.value, epoch);
          if (outcome !== null) setOutcome(null);
        }}
        aria-label="Message"
      />
      <div className={`compose-hint${showOutcome ? ` ${outcome.tone}` : hint === MODE_HINT[effective] ? ' mode-help' : ''}`}>{hint}</div>
      <div className="compose-tools">
        <div className="compose-actions">
          {s4 && (
            <>
              <button type="button" className="attach-btn" disabled={exited} onClick={() => files.current?.click()} aria-label="Attach files">
                <ComposerIcon path="M4 12h16M12 4v16" />
              </button>
              <button type="button" className="attach-btn" disabled={exited} onClick={() => camera.current?.click()} aria-label="Take a photo">
                <ComposerIcon path="M3 7h4l2-3h6l2 3h4v13H3zM16 13a4 4 0 1 1-8 0 4 4 0 1 1 8 0" />
              </button>
              {!exited && <LiveAudio key={`${epoch}:${draftKey}`} live={live.live} />}
              {recovery.offered && (
                <button
                  type="button"
                  className="attach-btn"
                  disabled={!recovery.ready}
                  title={recovery.blocked ?? 'Copy the text omp holds unsent on the desktop into this message'}
                  onClick={recovery.copy}
                  aria-label="Copy desktop draft"
                >
                  {recovery.copying ? <span className="busy" /> : <ComposerIcon path="M9 9h11v12H9zM5 15H3V3h11v2" />}
                </button>
              )}
              <input
                ref={files}
                type="file"
                multiple
                hidden
                onChange={(event) => {
                  addFiles(event.target.files);
                  event.target.value = '';
                }}
              />
              <input
                ref={camera}
                type="file"
                accept="image/*"
                capture="environment"
                hidden
                onChange={(event) => {
                  addFiles(event.target.files);
                  event.target.value = '';
                }}
              />
            </>
          )}
          {busy && (
            <button
              type="button"
              className="button danger small-btn"
              disabled={!can({ op: 'interrupt', live: live.live })}
              onClick={() => prefs.confirmInterrupt ? setConfirming(true) : void interrupt()}
              aria-label="Interrupt"
            >
              <ComposerIcon path="M6 6h12v12H6z" />
            </button>
          )}
          {confirming && busy && <ConfirmSheet title="Interrupt this turn?" message="Stop the current response without closing the session."
            facts={[['Session', live.title ?? live.label]]} confirm="Interrupt" disabled={!can({ op: 'interrupt', live: live.live })}
            onCancel={() => setConfirming(false)} onConfirm={() => { setConfirming(false); void interrupt(); }} />}
          {prefs.counters !== 'Hidden' && <button type="button" className="meterchip" onClick={onMeter} aria-label="Context usage">
            ◔ {share === null ? 'ctx' : `${Math.round(share * 100)}%`}
          </button>}
        </div>
        <button
          type="button"
          className="button primary send"
          disabled={!canSend}
          title={problem ?? undefined}
          onMouseDown={event => { if (prefs.keyboard) event.preventDefault(); }}
          onClick={() => void send()}
          aria-label={MODE_LABEL[effective]}
        >
          {sending ? <span className="busy" /> : <ComposerIcon path={MODE_PATH[effective]} />}
        </button>
      </div>
    </div>
  );
}
