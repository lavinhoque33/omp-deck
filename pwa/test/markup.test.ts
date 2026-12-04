import { describe, expect, test } from 'bun:test';
import { noticeBody, noticeHead, segments } from '../src/app/transcript/markup.ts';

describe('segments', () => {
  test('wrapper blocks split from the text around them, nested blocks stay in the body', () => {
    const text = 'before\n<system-notice>\nDone.\n<output id="x">\n{}\n</output>\n</system-notice>\nafter';
    expect(segments(text)).toEqual([
      { type: 'text', text: 'before\n' },
      { type: 'tag', name: 'system-notice', attrs: [], body: 'Done.\n<output id="x">\n{}\n</output>\n' },
      { type: 'text', text: 'after' },
    ]);
    const inner = segments('Done.\n<output id="x">\n{}\n</output>\n');
    expect(inner[1]).toEqual({ type: 'tag', name: 'output', attrs: [['id', 'x']], body: '{}\n' });
  });

  test('tags in fenced code, unclosed tags and capitalised names stay text', () => {
    for (const text of ['```\n<output>\nx\n</output>\n```', '<output>\nnever closed', '<Tooltip>\nx\n</Tooltip>', 'i=<id> inline']) {
      expect(segments(text)).toEqual([{ type: 'text', text }]);
    }
  });

  test('same-name blocks nest; one-line and empty forms count', () => {
    expect(segments('<a>\n<a>\nx\n</a>\n</a>')).toEqual([{ type: 'tag', name: 'a', attrs: [], body: '<a>\nx\n</a>\n' }]);
    expect(segments("<task-result id='T1' done>ok</task-result>\n<ping/>")).toEqual([
      { type: 'tag', name: 'task-result', attrs: [['id', 'T1'], ['done', '']], body: 'ok' },
      { type: 'tag', name: 'ping', attrs: [], body: '' },
    ]);
  });
});

describe('notices', () => {
  test('a background job result: job id, command with parentheses, last exit code', () => {
    const text =
      "<system-notice>\nBackground job bg_13 (python3 - <<'PY'\\nprint(f(x))\\nPY) has completed. Resume your work using the result below.\nTraceback …\n[took 75.29s] [exit code 1]\n</system-notice>";
    expect(noticeHead('async-result', text)).toEqual({ title: 'Background job bg_13', detail: "python3 - <<'PY'\\nprint(f(x))\\nPY", exit: 1 });
    expect(noticeBody(text).startsWith('Background job bg_13')).toBe(true);
    const ok = '<system-notice>\nBackground job bg_2 has completed.\nResume your work.\nfine\n\nCommand exited with code 0\n</system-notice>';
    expect(noticeHead('async-result', ok)).toEqual({ title: 'Background job bg_2', detail: null, exit: 0 });
  });

  test('any other notice: its kind and first line', () => {
    expect(noticeHead('skill-notice', '<system-notice>\n\nLoaded skill foo.\nMore.\n</system-notice>')).toEqual({
      title: 'Skill notice',
      detail: 'Loaded skill foo.',
      exit: null,
    });
    expect(noticeHead('info', 'Context 62% full')).toEqual({ title: 'Info', detail: 'Context 62% full', exit: null });
  });
});
