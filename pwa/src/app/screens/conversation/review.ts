// Review comments on a project's changes: unified-diff line numbering, picking lines, finding a
// comment's lines in a diff again, and the comments of a desktop that keeps none itself (memory
// plus sessionStorage, so a reload keeps them).

import * as api from '../../../remote/api.ts';

// ---- diff rows ------------------------------------------------------------------------------

export type RowKind = 'meta' | 'hunk' | 'plus' | 'minus' | 'context';

export interface DiffRow {
  text: string;
  kind: RowKind;
  /** The line number in the file after the change (plus and context rows). */
  newLine: number | null;
  /** The line number in the file before the change (minus and context rows). */
  oldLine: number | null;
}

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;

/** Numbers each line of a unified diff. */
export function diffRows(text: string): DiffRow[] {
  const rows: DiffRow[] = [];
  let oldLine = 0;
  let newLine = 0;
  let inHunk = false;
  const lines = text.split('\n');
  if (lines.length > 0 && lines[lines.length - 1] === '') lines.pop();
  for (const line of lines) {
    const hunk = HUNK.exec(line);
    if (hunk !== null) {
      oldLine = Number(hunk[1]);
      newLine = Number(hunk[2]);
      inHunk = true;
      rows.push({ text: line, kind: 'hunk', newLine: null, oldLine: null });
      continue;
    }
    if (!inHunk || line.startsWith('\\')) {
      rows.push({ text: line, kind: 'meta', newLine: null, oldLine: null });
      continue;
    }
    if (line.startsWith('+')) {
      rows.push({ text: line, kind: 'plus', newLine, oldLine: null });
      newLine += 1;
    } else if (line.startsWith('-')) {
      rows.push({ text: line, kind: 'minus', newLine: null, oldLine });
      oldLine += 1;
    } else if (line.startsWith(' ') || line === '') {
      rows.push({ text: line, kind: 'context', newLine, oldLine });
      newLine += 1;
      oldLine += 1;
    } else {
      // A file header of the next file in a combined diff.
      inHunk = false;
      rows.push({ text: line, kind: 'meta', newLine: null, oldLine: null });
    }
  }
  return rows;
}

// ---- lines a comment is on --------------------------------------------------------------------

export type Lines = Pick<api.CommentAt, 'side' | 'start' | 'end' | 'quote' | 'more'>;

/** The side and line a comment on `row` names: the old file's for a deleted row, else the new one's. */
export function lineOf(row: DiffRow | undefined): { side: api.LineSide; line: number } | null {
  if (row === undefined) return null;
  if (row.newLine !== null) return { side: 'new', line: row.newLine };
  return row.oldLine === null ? null : { side: 'old', line: row.oldLine };
}

/**
 * The lines between rows `a` and `b` (either order) on their common side, with their quoted text;
 * rows of the other side in between are not part of it. Null when a row names no line, the rows
 * are on different sides, or the diff leaves lines out between them.
 */
export function selectLines(rows: readonly DiffRow[], a: number, b: number): Lines | null {
  const first = lineOf(rows[a]);
  if (first === null || lineOf(rows[b])?.side !== first.side) return null;
  const lines: number[] = [];
  const quote: string[] = [];
  for (const row of rows.slice(Math.min(a, b), Math.max(a, b) + 1)) {
    const at = lineOf(row);
    if (at === null || at.side !== first.side) continue;
    const last = lines.at(-1);
    if (last !== undefined && at.line !== last + 1) return null;
    lines.push(at.line);
    if (quote.length < api.MAX_QUOTE_LINES) quote.push(row.text.slice(1));
  }
  const [start, end] = [lines[0], lines.at(-1)];
  if (start === undefined || end === undefined) return null;
  return { side: first.side, start, end, quote, more: lines.length > api.MAX_QUOTE_LINES };
}

/**
 * The first and last row `lines` are on in this diff: the quoted text nearest its line numbers
 * (another listing's diff numbers the same lines differently). Text that is no longer in the file
 * falls back to the numbers. Null when the diff does not show them.
 */
export function locate(rows: readonly DiffRow[], lines: Lines, place: api.LinePlace): { from: number; to: number } | null {
  const side = rows.flatMap((row, index) => {
    const at = lineOf(row);
    return at?.side === lines.side ? [{ index, line: at.line, text: row.text.slice(1) }] : [];
  });
  // The row of line `end`, or the last one before it this diff shows.
  const span = (from: number, end: number): { from: number; to: number } | null => {
    const first = side[from];
    if (first === undefined) return null;
    let to = first.index;
    for (let i = from; i < side.length; i += 1) {
      const row = side[i];
      if (row === undefined || row.line > end) break;
      to = row.index;
    }
    return { from: first.index, to };
  };
  const { quote, start, end } = lines;
  if (quote.length > 0) {
    let best: { from: number; line: number } | null = null;
    side.forEach((row, from) => {
      const here = quote.every((text, i) => side[from + i]?.text === text && side[from + i]?.line === row.line + i);
      if (here && (best === null || Math.abs(row.line - start) < Math.abs(best.line - start))) best = { from, line: row.line };
    });
    const found = best as { from: number; line: number } | null;
    if (found !== null) return span(found.from, found.line + (end - start));
    if (place === 'exact') return null;
  }
  return span(side.findIndex((row) => row.line >= start && row.line <= end), end);
}

/** "12", "12–15". */
export function rangeLabel(lines: { start: number; end: number }): string {
  return lines.start === lines.end ? String(lines.start) : `${lines.start}–${lines.end}`;
}

// ---- comments -------------------------------------------------------------------------------

/** The diff of `file` on screen: what it is of, and the listing side of an uncommitted one. */
export interface DiffView {
  file: string;
  about: api.CommentAbout;
  listed: api.DiffSide | null;
}

/** Whether the lines of `comment` can be in `view`: a commit's comments are in that commit only. */
export function isIn(comment: api.SavedComment, view: DiffView): boolean {
  if (comment.at === null || comment.at.file !== view.file) return false;
  const { about } = comment.at;
  if (about.type === 'commit' || view.about.type === 'commit') {
    return about.type === 'commit' && view.about.type === 'commit' && about.id === view.about.id;
  }
  return true;
}

/** What a comment says beside its line numbers: the branch or commit it is on, and what became of the lines. */
export function commentNotes(comment: api.SavedComment): { about: string | null; moved: string | null } {
  const about = comment.at?.about;
  return {
    about:
      about === undefined || about.type === 'uncommitted'
        ? null
        : about.type === 'branch'
          ? `since ${about.base}`
          : `${about.short} ${about.subject}`.trim(),
    moved: comment.place === 'exact' ? null : comment.place === 'edited' ? 'lines changed since' : 'lines deleted since',
  };
}

// ---- comments a desktop without FEATURE_REVIEW does not keep --------------------------------

export interface DraftComment extends api.SavedComment {
  /** The listing side of the diff it was written in. */
  listed: api.DiffSide | null;
}

export type ReviewAction =
  | { type: 'add'; at: api.CommentAt | null; listed: api.DiffSide | null; text: string }
  | { type: 'edit'; id: number; text: string }
  | { type: 'remove'; ids: readonly number[] };

export function reviewReducer(state: readonly DraftComment[], action: ReviewAction): readonly DraftComment[] {
  switch (action.type) {
    case 'add': {
      const id = state.reduce((max, entry) => Math.max(max, entry.id), 0) + 1;
      return [...state, { id, at: action.at, listed: action.listed, place: 'exact', text: action.text }];
    }
    case 'edit':
      return state.map((entry) => (entry.id === action.id ? { ...entry, text: action.text } : entry));
    case 'remove':
      return state.filter((entry) => !action.ids.includes(entry.id));
  }
}

/** The `review` op's comments and general text. */
export function reviewPayload(draft: readonly DraftComment[]): { comments: api.ReviewComment[]; general: string | null } {
  const general = draft.filter((entry) => entry.at === null).map((entry) => entry.text);
  return {
    comments: draft.flatMap(({ at, listed, text }) =>
      at === null || listed === null ? [] : [{ file: at.file, side: listed, start: at.start, end: at.end, text }],
    ),
    general: general.length > 0 ? general.join('\n\n') : null,
  };
}

const STORAGE_PREFIX = 'ompdeck.review.';
const EMPTY: readonly DraftComment[] = [];

/** Throws on anything that is not a stored list. */
function readDraft(json: string): DraftComment[] {
  const value: unknown = JSON.parse(json);
  if (!Array.isArray(value)) throw new Error('not a list of comments');
  return value.map((entry: unknown) => {
    const comment = api.readSavedComment(entry);
    const { listed } = entry as { listed?: unknown };
    if (listed !== 'staged' && listed !== 'unstaged' && listed !== 'untracked' && comment.at !== null) throw new Error('no listing side');
    return { ...comment, listed: comment.at === null ? null : (listed as api.DiffSide) };
  });
}

/** Per-project comments, kept in memory and mirrored to `storage` (sessionStorage). */
export class ReviewStore {
  readonly #storage: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'> | null;
  readonly #drafts = new Map<string, readonly DraftComment[]>();
  readonly #listeners = new Set<() => void>();

  constructor(storage: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'> | null) {
    this.#storage = storage;
  }

  readonly subscribe = (listener: () => void): (() => void) => {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  };

  get(project: string): readonly DraftComment[] {
    const cached = this.#drafts.get(project);
    if (cached !== undefined) return cached;
    let draft = EMPTY;
    try {
      const raw = this.#storage?.getItem(STORAGE_PREFIX + project) ?? null;
      if (raw !== null) draft = readDraft(raw);
    } catch {
      // Unreadable storage: start empty.
    }
    this.#drafts.set(project, draft);
    return draft;
  }

  dispatch(project: string, action: ReviewAction): void {
    const next = reviewReducer(this.get(project), action);
    this.#drafts.set(project, next);
    try {
      if (next.length === 0) this.#storage?.removeItem(STORAGE_PREFIX + project);
      else this.#storage?.setItem(STORAGE_PREFIX + project, JSON.stringify(next));
    } catch {
      // Storage full or unavailable: the comments stay in memory.
    }
    for (const listener of this.#listeners) listener();
  }
}

function sessionStore(): Pick<Storage, 'getItem' | 'setItem' | 'removeItem'> | null {
  try {
    return typeof sessionStorage === 'undefined' ? null : sessionStorage;
  } catch {
    return null;
  }
}

/** The app's comments for desktops that keep none. */
export const reviews = new ReviewStore(sessionStore());
