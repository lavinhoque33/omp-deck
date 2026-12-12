// The phone side of recovering omp's unsent desktop editor text: one hook shared by the chat
// composer and the terminal screen. The copy is always the user's own tap (never automatic), runs
// at most once at a time per session, and its answer is dropped when the session changed meanwhile.

import { type ReactNode, useCallback, useEffect, useRef, useState } from 'react';
import type { api } from '../../remote/index.ts';
import { ClientError } from '../client.ts';
import {
  type DraftNote,
  describeEditorDraftCopy,
  describeEditorDraftRefusal,
  editorDraftBlocked,
  editorDraftOffered,
} from '../draft.ts';
import { phaseOf } from '../screens/conversation/compose.ts';
import { useClient, useClientState } from './hooks.ts';

export interface EditorDraftControl {
  /** The desktop lists the feature, this phone holds Control and the session is under live control. */
  offered: boolean;
  /** The copy can run now: online, omp idle and none already running. */
  ready: boolean;
  /** Why it cannot run now, for a tooltip (null when ready or already running). */
  blocked: string | null;
  copying: boolean;
  /** What the last copy of this session did, until dismissed. */
  note: DraftNote | null;
  copy(): void;
  dismiss(): void;
}

export function useEditorDraft(live: api.LiveSession | null): EditorDraftControl {
  const client = useClient();
  const welcome = useClientState((state) => state.welcome);
  const online = useClientState((state) => state.conn.phase === 'online');
  const [copying, setCopying] = useState(false);
  const [note, setNote] = useState<DraftNote | null>(null);
  const running = useRef(false);
  /** Bumped when the session identity changes or the screen goes: an older copy then stays silent. */
  const generation = useRef(0);
  const mounted = useRef(true);

  const present = live !== null;
  const key = live?.live.key ?? '';
  const liveGeneration = live?.live.generation ?? -1;
  useEffect(() => {
    generation.current++;
    running.current = false;
    setCopying(false);
    setNote(null);
  }, [key, liveGeneration]);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const offered = editorDraftOffered(welcome, live);
  const blocked = live === null || !offered ? null : !online ? 'Offline.' : editorDraftBlocked(phaseOf(live));
  const ready = offered && blocked === null && !copying;

  const copy = useCallback(() => {
    if (running.current || !present) return;
    running.current = true;
    const mine = generation.current;
    const current = () => mine === generation.current && mounted.current;
    setCopying(true);
    setNote(null);
    client.copyEditorDraft({ key, generation: liveGeneration }).then(
      (result) => {
        const text = describeEditorDraftCopy(result);
        if (current()) setNote(text);
        // Left the screen meanwhile: the draft is in the session's composer; say so where it is seen.
        else if (mine === generation.current) client.notify(text.text, text.tone === 'warn' ? 'warn' : 'info');
      },
      (error: unknown) => {
        const refused = error instanceof ClientError && error.api !== null ? describeEditorDraftRefusal(error.api) : null;
        const text = refused ?? (error instanceof Error ? error.message : String(error));
        if (current()) setNote({ text, tone: 'warn', landed: false });
        else if (mine === generation.current) client.notify(text, 'warn');
      },
    ).finally(() => {
      if (mine !== generation.current) return;
      running.current = false;
      if (mounted.current) setCopying(false);
    });
  }, [client, present, key, liveGeneration]);

  return { offered, ready, blocked, copying, note, copy, dismiss: () => setNote(null) };
}

/**
 * What the user sees about a copy: the result of the last one (with `children` for follow-ups), or,
 * after an interrupt (`interrupted`), the offer to copy. Nothing shows otherwise, and nothing is
 * ever copied without a tap.
 */
export function DraftRecoveryBar({
  recovery,
  interrupted,
  onDismissOffer,
  children,
}: {
  recovery: EditorDraftControl;
  interrupted: boolean;
  onDismissOffer: () => void;
  children?: (note: DraftNote) => ReactNode;
}): ReactNode {
  if (!recovery.offered || (recovery.note === null && !interrupted)) return null;
  const note = recovery.note;
  return (
    <div className="draft-offer">
      {note !== null ? (
        <div className={`draft-note ${note.tone}`} role="status">
          <span className="grow">{note.text}</span>
          {children?.(note)}
          <button type="button" className="attach-x" onClick={recovery.dismiss} aria-label="Dismiss">
            ✕
          </button>
        </div>
      ) : (
        <div className="draft-note" role="status">
          <span className="grow">
            Interrupted. omp may have put your message back into its composer on the desktop.
            {recovery.blocked !== null && <small> {recovery.blocked}</small>}
          </span>
          <button type="button" className="button small-btn" disabled={!recovery.ready} onClick={recovery.copy}>
            {recovery.copying ? <span className="busy" /> : 'Copy desktop draft'}
          </button>
          <button type="button" className="attach-x" onClick={onDismissOffer} aria-label="Dismiss">
            ✕
          </button>
        </div>
      )}
    </div>
  );
}
