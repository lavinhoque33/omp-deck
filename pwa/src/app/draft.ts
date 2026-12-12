// Recovering the text omp holds unsent in its desktop editor (feature `editor_draft`): when the
// phone may offer the copy, how a copy merges into the phone composer, what the user is told and how
// omp's "clear your unsent message" confirmation reads. Pure; the client owns the request and its fences.

import type { api } from '../remote/index.ts';
import { mergeComposerPrefill } from './screens/conversation/compose.ts';

/**
 * Whether the phone offers the copy for `live`: the desktop lists `editor_draft`, this phone holds
 * Control, and the session runs under live control (an uncontrolled session has no editor to read).
 * An exited session has no editor either. Whether it can be asked right now (online, idle) is the
 * button's business.
 */
export function editorDraftOffered(
  welcome: Pick<api.Welcome, 'features' | 'permissions'> | null,
  live: Pick<api.LiveSession, 'live_control' | 'status'> | null,
): boolean {
  return (
    welcome !== null &&
    welcome.features.includes('editor_draft') &&
    welcome.permissions.control &&
    live !== null &&
    live.live_control &&
    live.status.state !== 'exited'
  );
}

/** Why the copy cannot run now, or null: omp answers `busy` while a turn runs. */
export function editorDraftBlocked(phase: 'idle' | 'busy' | 'starting' | 'attention' | 'exited'): string | null {
  switch (phase) {
    case 'idle':
      return null;
    case 'busy':
      return 'Available once omp is idle.';
    case 'starting':
      return 'Available once omp has started.';
    case 'attention':
      return 'Answer omp’s question first.';
    case 'exited':
      return 'The session has exited.';
  }
}

/**
 * The composer text after copying `desktop`: the desktop's text exactly as it is, then the phone's
 * own unsent text below it (nothing typed on the phone is lost). `added` is false when the phone
 * draft already begins with exactly this copy (a second tap, or the first one's answer arriving
 * twice), so a copy never doubles itself.
 */
export function mergeEditorDraft(local: string, desktop: string): { text: string; added: boolean } {
  if (desktop.length === 0) return { text: local, added: false };
  if (local === desktop || local.startsWith(`${desktop}\n\n`)) return { text: local, added: false };
  return { text: mergeComposerPrefill(local, desktop), added: true };
}

/** What a copy did. `stale`: the session or desktop changed while it was asked; nothing was written. */
export type EditorDraftCopy =
  | { status: 'copied'; chars: number; images: number }
  | { status: 'already'; chars: number; images: number }
  | { status: 'empty'; images: number }
  | { status: 'stale' };

/** A note the user reads after a copy. */
export interface DraftNote {
  text: string;
  tone: 'ok' | 'warn';
  /** The desktop text is now in the phone's message composer for this session. */
  landed: boolean;
}

function imagesText(images: number): string {
  return images === 1
    ? '1 image stays on the desktop. Sending will ask you to confirm clearing it.'
    : `${images} images stay on the desktop. Sending will ask you to confirm clearing them.`;
}

/** The note for a finished copy; images left on the desktop are named with the confirmation that follows. */
export function describeEditorDraftCopy(copy: EditorDraftCopy): DraftNote {
  switch (copy.status) {
    case 'copied':
    case 'already': {
      const lead =
        copy.status === 'copied'
          ? `Copied the desktop draft (${copy.chars} character${copy.chars === 1 ? '' : 's'}). Nothing was sent or cleared.`
          : 'The desktop draft is already in your message.';
      return copy.images > 0
        ? { text: `${lead} ${imagesText(copy.images)}`, tone: 'warn', landed: true }
        : { text: lead, tone: 'ok', landed: true };
    }
    case 'empty':
      return copy.images > 0
        ? { text: `The desktop draft has no text. ${imagesText(copy.images)}`, tone: 'warn', landed: false }
        : { text: 'The desktop draft is empty.', tone: 'ok', landed: false };
    case 'stale':
      return { text: 'The session changed meanwhile; nothing was copied.', tone: 'warn', landed: false };
  }
}

/** The failure text of a refused copy (`busy`, unavailable, too large) in this action's words, or null for any other refusal. */
export function describeEditorDraftRefusal(refused: api.ApiError): string | null {
  switch (refused.code) {
    case 'rejected':
      switch (refused.reason.code) {
        case 'busy':
          return 'omp is working; copy the draft once it is idle.';
        case 'exited':
          return 'The session has exited.';
        case 'stale':
          return 'The session changed meanwhile; nothing was copied.';
        default:
          return 'The desktop draft is not available right now.';
      }
    case 'too_large':
      return 'The desktop draft is too large to send to the phone. It stays on the desktop.';
    case 'unsupported':
    case 'not_found':
      return 'The desktop draft is not available.';
    default:
      return null;
  }
}
