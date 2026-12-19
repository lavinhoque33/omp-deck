import { describe, expect, test } from 'bun:test';
import { adaptTranscript } from '../src/app/transcript/adapter.ts';
import { noticePresentation, segments } from '../src/app/transcript/markup.ts';
import { fanOutReplies, forwardedReply, isLiteralResult, splitReadPath } from '../src/app/transcript/prose.ts';

const reply = '**Done.**\n\n- Checked `README.md`.';

describe('transcript prose boundaries', () => {
  test('preserves compound and tail read selectors without treating a port as a line number', () => {
    expect(splitReadPath('README.md:raw:2-3')).toEqual({ path: 'README.md', sel: 'raw:2-3' });
    expect(splitReadPath('README.md:2-3:raw')).toEqual({ path: 'README.md', sel: '2-3:raw' });
    expect(splitReadPath('README.markdown:-20')).toEqual({ path: 'README.markdown', sel: '-20' });
    expect(splitReadPath('skill://guide:2')).toEqual({ path: 'skill://guide', sel: '2' });
    expect(splitReadPath('http://localhost:8000')).toEqual({ path: 'http://localhost:8000', sel: null });
    expect(splitReadPath('http://localhost:8000/README.md:2')).toEqual({ path: 'http://localhost:8000/README.md', sel: '2' });
  });

  test('propagates a gateway-truncated result paired across turns and incomplete call arguments', () => {
    const entries = adaptTranscript([
      {
        type: 'tool_call', call_id: 'r', name: 'read', intent: null, summary: 'README.md',
        args: '{\n  "path": "README.md",\n  "sel": "ra…',
      },
      { type: 'user', text: 'Okay', at_unix_ms: 1, from_agent: false },
      { type: 'tool_result', call_id: 'r', name: 'read', text: '# Guide\n\nBegin…', is_error: false, truncated: true },
    ], 0);
    const first = entries[0];
    if (first?.kind !== 'assistant') throw new Error('Missing assistant turn');
    expect(first.calls.get('r')?.complete).toBe(false);
    expect(first.results.get('r')?.truncated).toBe(true);
    expect(first.results.get('r')?.content).toEqual([{ type: 'text', text: '# Guide\n\nBegin…' }]);
  });

  test('separates wait/watch reply prose from status, not from a forwarded approval or truncated reply', () => {
    const header = 'Watch: **literal session title** (ref) completed\n\nSession (ref) | status: completed';
    expect(forwardedReply(`${header}\n\n${reply}`)).toEqual({ header, body: reply });
    expect(forwardedReply(`${header}\n\n${reply}\n[… 12 more characters; full text in a.jsonl]`)).toBeNull();
    expect(forwardedReply('Background wait: child (s-00000001)\n\nkind: approve\nRun `make *`\n\nquestion: "123"')).toBeNull();
  });

  test('fan-out renders only complete successful child replies, not capped replies or failure text', () => {
    const first = 's-00000001 — First — done — feature/a';
    const second = 's-00000002 — Second — done — feature/b';
    const third = '(not opened) — Third — blocked — (no branch)';
    expect(fanOutReplies(`${first}\n${reply}\n\n${second}\n**Cut\n[… truncated]\n\n${third}\nError: *do not parse*\n\n`)).toEqual([
      { header: first, body: reply, prose: true },
      { header: second, body: '**Cut\n[… truncated]', prose: false },
      { header: third, body: 'Error: *do not parse*', prose: false },
    ]);
    expect(isLiteralResult('["**verbatim**"]')).toBe(true);
    expect(isLiteralResult('[**title**](https://example.com)')).toBe(false);
  });

  test('shell notices stay literal and Markdown folds survive XML-like notice splitting', () => {
    const payload = '[]\n*stdout*';
    const shell = noticePresentation('async-result', `<output>\n${payload}\n</output>`);
    expect(shell.literal).toBe(true);
    expect(shell.body).toBe(`${payload}\n`);
    const fold = '<details>\n<summary>Why</summary>\n\n**Reason**\n</details>';
    expect(segments(fold)).toEqual([{ type: 'text', text: fold }]);
    const incomplete = '<skill-notice path="foo"\n**Still prose**';
    expect(segments(incomplete)).toEqual([{ type: 'text', text: incomplete }]);
  });
});
