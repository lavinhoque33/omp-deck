// Reply image previews: the wire metadata (`previews` of assistant and tool_call items), its
// mapping onto transcript entries, and the cut of a reply's text around the previewed lines.

import { describe, expect, test } from 'bun:test';
import { adaptTranscript, outReply } from '../src/app/transcript/adapter.ts';
import { splitReply } from '../src/app/transcript/previews.ts';
import { ApiDecodeError, decodeEvent } from '../src/remote/api.ts';
import type { api } from '../src/remote/index.ts';

const utf8 = (text: string): Uint8Array => new TextEncoder().encode(text);
const IMG = '<img src="A youtube rvx/work/caption pair.png" alt="Captions wrapping at sentence boundaries">';
const ref = { blob: 'p-0123456789abcdef', mime: 'image/png', bytes: 0 };
const preview = (line: number, alt = 'Captions wrapping at sentence boundaries'): api.ReplyImage => ({ line, alt, image: ref });
const ranged = (text: string, syntax: string, alt: string): api.ReplyImage => {
  const start = text.indexOf(syntax);
  return { ...preview(text.slice(0, start).split('\n').length - 1, alt), start, end: start + syntax.length };
};

function items(...wire: unknown[]): api.Item[] {
  const event = decodeEvent(
    utf8(
      JSON.stringify({
        type: 'feed',
        feed: { feed: 'transcript', session: 's', agent: null, tail: 1 },
        value: { feed: 'transcript', start: 0, items: wire, reset: true },
      }),
    ),
  );
  if (event.type !== 'feed' || event.value.feed !== 'transcript') throw new Error('expected a transcript feed');
  return event.value.items;
}

describe('previews on the wire', () => {
  test('assistant and tool_call items carry them; without the field the decoded item has none', () => {
    const wire = [
      { type: 'assistant', text: `a\n${IMG}`, model: null, at_unix_ms: null, previews: [{ line: 1, alt: 'x', image: ref }] },
      { type: 'tool_call', call_id: 'c', name: 'write', intent: null, summary: 's', args: '{}', previews: [{ line: 0, start: 2, end: 10, alt: '', image: ref }] },
      { type: 'assistant', text: 'plain', model: null, at_unix_ms: null },
      { type: 'tool_call', call_id: 'd', name: 'write', intent: null, summary: 's', args: '{}' },
    ];
    const [first, second, third, fourth] = items(...wire);
    expect(first).toEqual(wire[0] as api.Item);
    expect(second).toEqual(wire[1] as api.Item);
    expect('previews' in (third as object)).toBe(false);
    expect('previews' in (fourth as object)).toBe(false);
  });

  test('a malformed preview rejects the item', () => {
    const assistant = (previews: unknown) => ({ type: 'assistant', text: 't', model: null, at_unix_ms: null, previews });
    for (const bad of [
      [{ line: -1, alt: '', image: ref }],
      [{ line: 1.5, alt: '', image: ref }],
      [{ line: 0, image: ref }],
      [{ line: 0, alt: '', image: { blob: 'p-0', mime: 'image/png' } }],
      [{ line: 0, alt: '', image: 'p-0123456789abcdef' }],
      [{ ...preview(0), start: 0 }],
      [{ ...preview(0), end: 4 }],
      [{ ...preview(0), start: 0, end: null }],
      [{ ...preview(0), start: 1, end: 1 }],
      [{ ...preview(0), start: 2, end: 1 }],
      [{ ...preview(0), start: -1, end: 1 }],
      [{ ...preview(0), start: 0, end: 1.5 }],
      'previews',
    ]) {
      expect(() => items(assistant(bad))).toThrow(ApiDecodeError);
    }
  });
});

describe('adaptTranscript previews', () => {
  test('keyed by the reply block they belong to, for text and write out://', () => {
    const args = { path: 'out://reply.md', content: `Done:\n${IMG}\nok` };
    const entries = adaptTranscript(
      [
        { type: 'assistant', text: `Look:\n${IMG}`, model: null, at_unix_ms: 1, previews: [preview(1)] },
        { type: 'assistant', text: 'no images', model: null, at_unix_ms: 2 },
        {
          type: 'tool_call',
          call_id: 'w',
          name: 'write',
          intent: null,
          summary: 'write out://reply.md',
          args: JSON.stringify(args),
          args_value: args,
          previews: [preview(1)],
        },
        { type: 'tool_result', call_id: 'w', name: 'write', text: 'ok', is_error: false, truncated: false },
      ],
      0,
    );
    const turn = entries[0];
    if (turn?.kind !== 'assistant') throw new Error('expected an assistant turn');
    expect([...turn.previews.keys()]).toEqual([0, 2]);
    expect(turn.previews.get(0)).toEqual([preview(1)]);
    const call = turn.message.content[2];
    if (call?.type !== 'toolCall') throw new Error('expected the write call');
    expect(outReply(call, turn.results.get('w'))).toBe(args.content);
    expect(turn.previews.get(2)).toEqual([preview(1)]);
  });

  test('an older gateway leaves no previews and the text untouched', () => {
    const entries = adaptTranscript([{ type: 'assistant', text: `Look:\n${IMG}`, model: null, at_unix_ms: 1 }], 0);
    const turn = entries[0];
    if (turn?.kind !== 'assistant') throw new Error('expected an assistant turn');
    expect(turn.previews.size).toBe(0);
    expect(turn.message.content).toEqual([{ type: 'text', text: `Look:\n${IMG}` }]);
  });

  test('a result arriving for an earlier turn keeps that turn previews', () => {
    const entries = adaptTranscript(
      [
        { type: 'assistant', text: `Look:\n${IMG}`, model: null, at_unix_ms: 1, previews: [preview(1)] },
        { type: 'tool_call', call_id: 'c', name: 'bash', intent: null, summary: 's', args: '{}' },
        { type: 'user', text: 'next', from_agent: false, at_unix_ms: 2 },
        { type: 'tool_result', call_id: 'c', name: 'bash', text: 'late', is_error: false, truncated: false },
      ],
      0,
    );
    const turn = entries[0];
    if (turn?.kind !== 'assistant') throw new Error('expected an assistant turn');
    expect(turn.results.has('c')).toBe(true);
    expect(turn.previews.get(0)).toEqual([preview(1)]);
  });
});

describe('splitReply', () => {
  test('swaps the named standalone line, keeping the surrounding Markdown verbatim', () => {
    const text = `Before **bold**\n\n${IMG}\n\n- after\n\`\`\`html\n${IMG}\n\`\`\``;
    expect(splitReply(text, [preview(2)])).toEqual([
      { kind: 'text', text: 'Before **bold**\n\n' },
      { kind: 'image', preview: preview(2), source: IMG },
      { kind: 'text', text: `\n\n- after\n\`\`\`html\n${IMG}\n\`\`\`` },
    ]);
  });

  test('without previews, or none usable, the text is one untouched part', () => {
    const text = `a\n${IMG}\nb`;
    const whole = [{ kind: 'text' as const, text }];
    expect(splitReply(text, undefined)).toEqual(whole);
    expect(splitReply(text, [])).toEqual(whole);
    // out of range, a line that is not an <img> line
    expect(splitReply(text, [preview(9), preview(0), preview(2)])).toEqual(whole);
    // an inline token, a tag with trailing text, a quoted line
    const inline = `see ${IMG} here\n${IMG} trailing\n> ${IMG}`;
    expect(splitReply(inline, [preview(0), preview(1), preview(2)])).toEqual([{ kind: 'text', text: inline }]);
  });

  test('several previews in order, a repeated line once, adjacent images, CRLF and indented lines', () => {
    const text = `${IMG}\r\n${IMG}\r\ntext\r\n  ${IMG}  `;
    const a = preview(0, 'a');
    const b = preview(1, 'b');
    const c = preview(3, 'c');
    expect(splitReply(text, [c, b, a, preview(0, 'dup')])).toEqual([
      { kind: 'image', preview: a, source: `${IMG}\r` },
      { kind: 'text', text: '\n' },
      { kind: 'image', preview: b, source: `${IMG}\r` },
      { kind: 'text', text: '\ntext\r\n' },
      { kind: 'image', preview: c, source: `  ${IMG}  ` },
    ]);
  });

  test('a skipped preview leaves its line as literal text next to the shown ones', () => {
    const text = `${IMG}\nmid\n${IMG}`;
    expect(splitReply(text, [preview(0), preview(1)])).toEqual([
      { kind: 'image', preview: preview(0), source: IMG },
      { kind: 'text', text: `\nmid\n${IMG}` },
    ]);
  });

  test('UTF-16 ranges replace complete inline and multiline image syntax while preserving Markdown and directives', () => {
    const img = "<IMG\n src = 'shot.png' alt='one' />";
    const markdown = '![two](<another shot.png> "with title")';
    const text = `:::tip Preview\r\n😀 **Before ${img} and ${markdown} after**\r\n:::`;
    const a = ranged(text, img, 'one');
    const b = ranged(text, markdown, 'two');
    expect(splitReply(text, [b, a])).toEqual([
      { kind: 'text', text: ':::tip Preview\r\n😀 **Before ' },
      { kind: 'image', preview: a, source: img },
      { kind: 'text', text: ' and ' },
      { kind: 'image', preview: b, source: markdown },
      { kind: 'text', text: ' after**\r\n:::' },
    ]);
    expect(splitReply(text, [{ ...a, start: a.start! - 1 }, { ...b, end: text.length + 1 }])).toEqual([{ kind: 'text', text }]);
  });

  test('only a ranged img inside a closed HTML drawing fence can replace code', () => {
    for (const [lang, close] of [['text', '\n~~~'], ['html', ''], ['htm', '\n~~~']] as const) {
      const text = `~~~${lang}\n${IMG}${close}`;
      const current = ranged(text, IMG, 'one');
      expect(splitReply(text, [preview(1)])).toEqual([{ kind: 'text', text }]);
      expect(splitReply(text, [current])).toEqual(lang === 'htm' ? [
        { kind: 'text', text: '~~~htm\n' },
        { kind: 'image', preview: current, source: IMG },
        { kind: 'text', text: '\n~~~' },
      ] : [{ kind: 'text', text }]);
    }
    const escaped = `Literal \\${IMG}`;
    expect(splitReply(escaped, [ranged(escaped, IMG, 'one')])).toEqual([{ kind: 'text', text: escaped }]);
  });
});
