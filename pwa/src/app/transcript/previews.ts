// Image previews of a reply (`api.ReplyImage`): the gateway names the zero-based lines of the
// reply's exact text that are a standalone `<img …>` it resolved to a project image. The phone
// never reads a path or an attribute out of that HTML (it stays escaped text everywhere else); it
// only swaps those whole lines for the previews, around the text kept as is.

import type { api } from '../../remote/index.ts';

export type ReplyPart =
  | { kind: 'text'; text: string }
  | { kind: 'image'; preview: api.ReplyImage };

/** A line that is nothing but one `<img …>` tag: the only line a preview may stand in for. */
const IMG_LINE = /^\s*<img\b.*>\s*$/i;

/**
 * Cuts `text` at the lines `previews` name: the text between them stays verbatim (rendered as
 * Markdown by the caller), each named line becomes an image part. A preview whose line is out of
 * range, is not a standalone `<img>` line in this text (a stale or misaligned reference, or text
 * cut at a cap), or repeats a line already taken is left out, its line staying plain text. Without
 * usable previews the whole text is one text part, exactly as an older gateway sends it.
 */
export function splitReply(text: string, previews: readonly api.ReplyImage[] | undefined): ReplyPart[] {
  if (previews === undefined || previews.length === 0) return [{ kind: 'text', text }];
  const lines = text.split('\n');
  const byLine = new Map<number, api.ReplyImage>();
  for (const preview of previews) {
    const line = lines[preview.line];
    if (line === undefined || byLine.has(preview.line) || !IMG_LINE.test(line)) continue;
    byLine.set(preview.line, preview);
  }
  if (byLine.size === 0) return [{ kind: 'text', text }];
  const parts: ReplyPart[] = [];
  let from = 0;
  const flush = (to: number): void => {
    const chunk = lines.slice(from, to).join('\n');
    if (chunk.trim() !== '') parts.push({ kind: 'text', text: chunk });
  };
  for (const [index, preview] of [...byLine].sort((a, b) => a[0] - b[0])) {
    flush(index);
    parts.push({ kind: 'image', preview });
    from = index + 1;
  }
  flush(lines.length);
  return parts;
}
