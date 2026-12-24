// Files marked as reviewed: how a listed file stands, and which one to look at next. The desktop
// keeps the marks and tells which of them still count.

import type * as api from '../../../remote/api.ts';

/** `reviewed`: as it is now. `changed`: it was, and is another change since. `null`: never. */
export type Standing = 'reviewed' | 'changed' | null;

/** The diffs a listed file has; one, called `unstaged`, in a comparison (`compared`) and in a conflict. */
export function sides(file: api.ChangedFile, compared: boolean): api.DiffSide[] {
  if (compared || file.conflicted) return ['unstaged'];
  const out: api.DiffSide[] = [];
  if (file.unstaged !== null) out.push('unstaged');
  if (file.staged !== null) out.push('staged');
  if (file.untracked) out.push('untracked');
  return out.length === 0 ? ['unstaged'] : out;
}

/** A file is reviewed once all of its diffs are. */
export function standing(marks: readonly api.FileMark[], path: string, of: readonly api.DiffSide[]): Standing {
  const own = marks.filter((mark) => mark.path === path && of.includes(mark.side));
  if (own.some((mark) => mark.changed)) return 'changed';
  return of.every((side) => own.some((mark) => mark.side === side)) ? 'reviewed' : null;
}

export interface FileDiff {
  file: api.ChangedFile;
  side: api.DiffSide;
}

/**
 * The first diff that is not reviewed after `at`, in the list's order and from the top again after its end; never
 * `at` itself. `null` at the end of the review.
 */
export function nextUnreviewed(files: readonly api.ChangedFile[], marks: readonly api.FileMark[], compared: boolean, at: FileDiff | null): FileDiff | null {
  // An untracked folder has no diff on a phone.
  const diffs = files.filter((file) => !file.is_dir).flatMap((file) => sides(file, compared).map((side) => ({ file, side })));
  const here = at === null ? -1 : diffs.findIndex((diff) => diff.file.path === at.file.path && diff.side === at.side);
  const rest = [...diffs.slice(here + 1), ...diffs.slice(0, Math.max(here, 0))];
  return rest.find((diff) => standing(marks, diff.file.path, [diff.side]) !== 'reviewed') ?? null;
}
