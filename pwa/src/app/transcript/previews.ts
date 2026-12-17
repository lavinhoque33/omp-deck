// Match opaque gateway previews back to the exact reply (not to normalized Markdown).

import type { api } from '../../remote/index.ts';

const IMG = /^<img(?=[\s/>])(?:[^"'<>]|"[^"]*"|'[^']*')*>$/i;
const fenceLine = /^(?: {0,3}>[ \t]?)* {0,3}(?:(?:[-+*]|\d+[.)])[ \t]+)? {0,3}(`{3,}|~{3,})(.*)$/;

function imageSyntax(source: string): boolean {
  if (source.startsWith('<')) return IMG.test(source);
  if (!source.startsWith('![')) return false;
  let brackets = 1;
  let i = 2;
  for (; i < source.length; i++) {
    const char = source[i];
    if (char === '\\') i++;
    else if (char === '[') brackets++;
    else if (char === ']' && --brackets === 0) break;
  }
  if (source[++i] !== '(' || !source.endsWith(')')) return false;
  // Angle destinations and quoted titles can contain parentheses without opening a new level.
  let parens = 1;
  let quoted: string | undefined;
  for (i++; i < source.length; i++) {
    const char = source[i]!;
    if (char === '\\') i++;
    else if (quoted) {
      if (char === quoted) quoted = undefined;
    } else if (char === '<') quoted = '>';
    else if ((char === '"' || char === "'") && /\s/.test(source[i - 1]!)) quoted = char;
    else if (char === '(') parens++;
    else if (char === ')' && --parens === 0) return i === source.length - 1;
  }
  return false;
}

interface Span {
  start: number;
  end: number;
}

export type ReplyPart =
  | { kind: 'text'; text: string }
  | { kind: 'image'; preview: api.ReplyImage; source: string };

/** Match complete image syntax only; never rebase a stale or truncated span onto its legacy line. */
export function splitReply(text: string, previews: readonly api.ReplyImage[] | undefined): ReplyPart[] {
  if (!previews?.length) return [{ kind: 'text', text }];
  const lines: Span[] = [];
  const fences: (Span & { drawing: boolean })[] = [];
  let offset = 0;
  let fence: (Span & { marker: string; drawing: boolean }) | undefined;
  for (const line of text.split('\n')) {
    const end = offset + line.length;
    lines.push({ start: offset, end });
    const marker = fenceLine.exec(line.replace(/\r$/, ''));
    if (marker) {
      const run = marker[1]!;
      const tail = marker[2]!;
      if (fence) {
        if (run[0] === fence.marker[0] && run.length >= fence.marker.length && tail.trim() === '') {
          fences.push({ start: fence.start, end, drawing: fence.drawing });
          fence = undefined;
        }
      } else if (run[0] === '~' || !tail.includes('`')) {
        fence = { start: offset, end: text.length, marker: run, drawing: /^html?$/i.test(tail.trim()) };
      }
    }
    offset = end + 1;
  }
  if (fence) fences.push({ ...fence, drawing: false });
  const spans: (Span & { preview: api.ReplyImage; drawing: boolean })[] = [];
  const starts = new Set<number>();
  for (const preview of previews) {
    const legacy = preview.start === undefined && preview.end === undefined;
    const range = legacy ? lines[preview.line] : preview;
    const start = range?.start, end = range?.end;
    if (start === undefined || end === undefined || start >= end || end > text.length || starts.has(start)) continue;
    const source = text.slice(start, end);
    let escaped = false;
    for (let i = start - 1; text[i] === '\\'; i--) escaped = !escaped;
    if (escaped || (legacy ? !IMG.test(source.trim()) : !imageSyntax(source))) continue;
    spans.push({ start, end, preview, drawing: !legacy && source.startsWith('<') });
    starts.add(start);
  }
  spans.sort((a, b) => a.start - b.start);
  const parts: ReplyPart[] = [];
  let from = 0;
  let fenceIndex = 0;
  for (const { start, end, preview, drawing } of spans) {
    while (fences[fenceIndex] && fences[fenceIndex]!.end < start) fenceIndex++;
    const fence = fences[fenceIndex];
    if (start < from || (fence && fence.start < end && !(fence.drawing && drawing && start >= fence.start && end <= fence.end))) continue;
    if (from < start) parts.push({ kind: 'text', text: text.slice(from, start) });
    parts.push({ kind: 'image', preview, source: text.slice(start, end) });
    from = end;
  }
  if (from < text.length || parts.length === 0) parts.push({ kind: 'text', text: text.slice(from) });
  return parts;
}
