import { escapeHtml } from '../lib/format';
import type { Token, TokenizerAndRendererExtension } from '../pi-utils/marked';
import { DRAWING_HTML_TAGS } from '../../../app/transcript/drawing';
import { MAX_DRAWING_BYTES } from '../../../app/transcript/raster-data';

const TAG = /<(\/?)([a-z][\w-]*)(?=[\s/>])(?:[^<>"']|"[^"]*"|'[^']*')*>|<!--[\s\S]*?-->/iy;
const HTML_VOID = /^(?:br|col|hr|img|wbr)$/;
const RAW_HEAD = /^ {0,3}<(?:svg|style|html)(?=[\s/>])/i;
const CSS_CLOSE = /<\/style\s*>/gi;

/** Only complete elements become drawings; bound the scan and let the sanitizer validate the tree. */
function elementAt(source: string, start: number): { end: number; tag: string } | undefined {
  TAG.lastIndex = start;
  const open = TAG.exec(source);
  if (!open?.[2] || open[1]) return undefined;
  const tag = open[2].toLowerCase();
  if (tag !== 'svg' && tag !== 'style' && tag !== 'html' && !DRAWING_HTML_TAGS.has(tag)) return undefined;
  if (tag === 'img' && !/\bdata:image\//i.test(open[0])) return undefined;
  if (HTML_VOID.test(tag) || /\/\s*>$/.test(open[0])) return { end: TAG.lastIndex, tag };
  let depth = 1;
  let offset = TAG.lastIndex;
  for (let tokens = 0; offset < source.length && tokens < 1000; tokens++) {
    if (tag === 'style') {
      CSS_CLOSE.lastIndex = offset;
      if (CSS_CLOSE.exec(source)) return { end: CSS_CLOSE.lastIndex, tag };
      return undefined;
    }
    offset = source.indexOf('<', offset);
    if (offset < 0) return undefined;
    TAG.lastIndex = offset;
    const nested = TAG.exec(source);
    if (nested?.[2]?.toLowerCase() === tag) {
      if (nested[1]) {
        if (--depth === 0) return { end: TAG.lastIndex, tag };
      } else if (!/\/\s*>$/.test(nested[0]) && ++depth > 32) return undefined;
    }
    offset = nested ? TAG.lastIndex : offset + 1;
  }
  return undefined;
}

export function drawingSlot(language: string, source: string, inline = false): string {
  const tag = inline ? 'span' : 'div';
  return `<${tag} data-drawing="${language}">${escapeHtml(source)}</${tag}>`;
}

export const rawDrawingBlock: TokenizerAndRendererExtension = {
  name: 'rawDrawingBlock', level: 'block', childTokens: ['trailing'],
  start(src) { return RAW_HEAD.test(src) ? 0 : undefined; },
  tokenizer(src) {
    if (!/^ {0,3}</.test(src)) return undefined;
    const source = src.slice(0, MAX_DRAWING_BYTES + 1);
    const head = /^ {0,3}(?:<!doctype html>\s*)?/i.exec(source)![0].length;
    let element = elementAt(source, head);
    if (!element || element.tag === 'span') return undefined;
    let { end } = element;
    const { tag } = element;
    // Adjacent HTML roots (including <style> followed by its visual content) share a shadow root.
    if (tag !== 'svg') {
      let top = end;
      while (top < source.length) {
        while (/\s/.test(source[top] ?? '')) top++;
        if (tag !== 'style' && /\n[ \t]*\n/.test(source.slice(end, top))) break;
        element = elementAt(source, top);
        if (!element) break;
        end = top = element.end;
      }
    }
    const newline = src.indexOf('\n', end);
    const stop = newline === -1 ? src.length : newline;
    if (stop > MAX_DRAWING_BYTES) return undefined;
    const trailing: Token[] = [];
    if (src.slice(end, stop).trim()) this.lexer.inline(src.slice(end, stop), trailing);
    return { type: 'rawDrawingBlock', raw: src.slice(0, newline === -1 ? stop : stop + 1),
      source: source.slice(0, end), trailing, language: tag === 'svg' ? 'svg' : 'html' };
  },
  renderer(token) {
    const tail = token.trailing.length ? `<p>${this.parser.parseInline(token.trailing)}</p>` : '';
    return drawingSlot(token.language, token.source) + tail;
  },
};

export const rawDrawingInline: TokenizerAndRendererExtension = {
  name: 'rawDrawingInline', level: 'inline',
  startFrom(src, from) { const next = src.indexOf('<', from); return next < 0 ? undefined : next; },
  tokenizer(src) {
    if (!src.startsWith('<')) return undefined;
    const element = elementAt(src.slice(0, MAX_DRAWING_BYTES + 1), 0);
    // omp's bare span wrappers retain their existing inline Markdown semantics.
    if (!element || element.tag === 'style' || element.tag === 'html' || (element.tag === 'span' && /^<span\s*>/i.test(src))) return undefined;
    const raw = src.slice(0, element.end);
    return { type: 'rawDrawingInline', raw, language: element.tag === 'svg' ? 'svg' : 'html' };
  },
  renderer(token) { return drawingSlot(token.language, token.raw, true); },
};
