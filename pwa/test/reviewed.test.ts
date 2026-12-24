import { describe, expect, test } from 'bun:test';
import { nextUnreviewed, sides, standing } from '../src/app/screens/conversation/reviewed.ts';
import type { api } from '../src/remote/index.ts';

const file = (path: string, patch: Partial<api.ChangedFile> = {}): api.ChangedFile => ({
  path, orig_path: null, staged: null, unstaged: 'modified', untracked: false, conflicted: false, is_dir: false, ...patch,
});
const mark = (path: string, side: api.DiffSide = 'unstaged', changed = false): api.FileMark => ({ path, side, changed });
const both = file('both.rs', { staged: 'modified' });

describe('reviewed files', () => {
  test('a file counts once its staged and its unstaged diff were reviewed', () => {
    const of = sides(both, false);
    expect(of).toEqual(['unstaged', 'staged']);
    expect(standing([mark('both.rs')], 'both.rs', of)).toBeNull();
    expect(standing([mark('both.rs'), mark('both.rs', 'staged')], 'both.rs', of)).toBe('reviewed');
    expect(standing([mark('both.rs'), mark('both.rs', 'staged', true)], 'both.rs', of)).toBe('changed');
    // A comparison and a conflict have one diff.
    expect(sides(both, true)).toEqual(['unstaged']);
    expect(sides(file('c.rs', { staged: 'modified', conflicted: true }), false)).toEqual(['unstaged']);
  });

  test('the next one is searched after the one on screen, then from the top', () => {
    const files = [file('a.rs'), both, file('new/', { unstaged: null, untracked: true, is_dir: true }), file('z.rs')];
    const next = (marks: api.FileMark[], at: Parameters<typeof nextUnreviewed>[3]) => {
      const found = nextUnreviewed(files, marks, false, at);
      return found && `${found.file.path} ${found.side}`;
    };
    expect(next([], null)).toBe('a.rs unstaged');
    expect(next([], { file: both, side: 'unstaged' })).toBe('both.rs staged');
    expect(next([], { file: both, side: 'staged' })).toBe('z.rs unstaged');
    expect(next([mark('a.rs', 'unstaged', true)], { file: files[3]!, side: 'unstaged' })).toBe('a.rs unstaged');
    // All others are done: the one on screen is never the next.
    const done = [mark('a.rs'), mark('both.rs'), mark('both.rs', 'staged')];
    expect(next(done, { file: files[3]!, side: 'unstaged' })).toBeNull();
    expect(next(done, null)).toBe('z.rs unstaged');
  });
});
