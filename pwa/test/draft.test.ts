import { describe, expect, test } from 'bun:test';
import {
  describeEditorDraftCopy,
  describeEditorDraftRefusal,
  editorDraftBlocked,
  editorDraftOffered,
  mergeEditorDraft,
} from '../src/app/draft.ts';

const welcome = (features: string[], control = true) => ({ features, permissions: { control, manage: false } });
const live = (patch: { live_control?: boolean; exited?: boolean } = {}) => ({
  live_control: patch.live_control ?? true,
  status: patch.exited === true ? ({ state: 'exited', clean: true } as const) : ({ state: 'idle' } as const),
});

describe('when the copy is offered', () => {
  test('needs the welcome feature, Control and a session under live control', () => {
    expect(editorDraftOffered(welcome(['s4', 'editor_draft']), live())).toBe(true);
    expect(editorDraftOffered(welcome(['s4']), live())).toBe(false);
    expect(editorDraftOffered(welcome(['s4', 'editor_draft'], false), live())).toBe(false);
    expect(editorDraftOffered(welcome(['s4', 'editor_draft']), live({ live_control: false }))).toBe(false);
    expect(editorDraftOffered(welcome(['s4', 'editor_draft']), live({ exited: true }))).toBe(false);
    expect(editorDraftOffered(null, live())).toBe(false);
    expect(editorDraftOffered(welcome(['s4', 'editor_draft']), null)).toBe(false);
  });

  test('only an idle omp can be asked', () => {
    expect(editorDraftBlocked('idle')).toBeNull();
    for (const phase of ['busy', 'starting', 'attention', 'exited'] as const) expect(editorDraftBlocked(phase)).not.toBeNull();
  });
});

describe('merging into the phone composer', () => {
  test('the desktop text goes first, exactly, and the phone text stays below it', () => {
    expect(mergeEditorDraft('', ' a\n\n  b\t\n')).toEqual({ text: ' a\n\n  b\t\n', added: true });
    expect(mergeEditorDraft('mine', 'theirs')).toEqual({ text: 'theirs\n\nmine', added: true });
  });

  test('an empty desktop draft changes nothing', () => {
    expect(mergeEditorDraft('mine', '')).toEqual({ text: 'mine', added: false });
  });

  test('a copy already at the top is not repeated, a coincidental substring is', () => {
    expect(mergeEditorDraft('same', 'same')).toEqual({ text: 'same', added: false });
    expect(mergeEditorDraft('same\n\nmore', 'same')).toEqual({ text: 'same\n\nmore', added: false });
    expect(mergeEditorDraft('same but longer', 'same')).toEqual({ text: 'same\n\nsame but longer', added: true });
    expect(mergeEditorDraft('x same y', 'same')).toEqual({ text: 'same\n\nx same y', added: true });
  });
});

describe('what the user is told', () => {
  test('a plain copy says nothing was sent or cleared', () => {
    const note = describeEditorDraftCopy({ status: 'copied', chars: 1, images: 0 });
    expect(note.tone).toBe('ok');
    expect(note.landed).toBe(true);
    expect(note.text).toContain('1 character)');
    expect(note.text).toContain('Nothing was sent or cleared');
  });

  test('images stay on the desktop and a later send asks before clearing them', () => {
    const one = describeEditorDraftCopy({ status: 'copied', chars: 5, images: 1 });
    const many = describeEditorDraftCopy({ status: 'already', chars: 5, images: 3 });
    expect(one.tone).toBe('warn');
    expect(one.text).toContain('1 image stays on the desktop');
    expect(one.text).toContain('confirm clearing it');
    expect(many.text).toContain('3 images stay on the desktop');
    expect(many.text).toContain('confirm clearing them');
    const imagesOnly = describeEditorDraftCopy({ status: 'empty', images: 2 });
    expect(imagesOnly.landed).toBe(false);
    expect(imagesOnly.text).toContain('no text');
    expect(imagesOnly.text).toContain('2 images');
    expect(describeEditorDraftCopy({ status: 'empty', images: 0 }).text).toBe('The desktop draft is empty.');
    expect(describeEditorDraftCopy({ status: 'stale' }).landed).toBe(false);
  });

  test('refusals are named in this action’s words', () => {
    expect(describeEditorDraftRefusal({ code: 'rejected', reason: { code: 'busy' } })).toContain('once it is idle');
    expect(describeEditorDraftRefusal({ code: 'too_large' })).toContain('stays on the desktop');
    expect(describeEditorDraftRefusal({ code: 'unsupported' })).toContain('not available');
    expect(describeEditorDraftRefusal({ code: 'failed', message: 'x' })).toBeNull();
  });
});
