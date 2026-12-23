// The numbered options a reply ends with ("Which one? 1. … 2. …"), offered as buttons. Mirrors
// crates/deck-core/src/choices.rs line by line; both must answer
// crates/deck-core/tests/vectors/choices.json alike.

export interface Choice { n: number; label: string; recommended: boolean }

/** More options than this are a list to read, not buttons. */
const MOST = 8;
/** Characters a reply may go on for after its last option. */
const TAIL = 500;
const LABEL = 64;
/** The lines above the list call it a choice, or the words below it ask for one. */
const INTRO = /\b(?:options?|choices?|choose|pick|next|recommend(?:ed|ation)?|prefer|i could|you could|would you|want me to|do you want|which (?:one|of|would|should|do))\b/i;
const ASK = /\b(?:which (?:one|of|option|would|should|do|direction|way|first)|pick|choose|prefer|say (?:the )?(?:[0-9]|number|which|do)|reply with|tell me which|just say|1 or 2|one of (?:these|them))\b|^which\b/im;
const MARKER = /^( {0,3})(?:[-*+] +)?(?:#{1,6} +)?(\*\*|__)?(?:option +)?\(?([0-9]{1,2})(?:[.):](\*\*|__)?|(\*\*|__))(?: +(.*))?$/i;
const RECOMMEND = /recommend/i;

/** The options `reply` ends with; empty when it does not end in a choice. */
export function choices(reply: string): Choice[] {
  const lines = reply.split('\n').map(l => l.trimEnd());
  const opaque: boolean[] = [];
  let fence = '';
  let found: { n: number; line: number; text: string }[] = [];
  let depth = 0;
  // A line at the list's own depth came after its last option: a deeper list is a new one.
  let left = false;
  for (const [i, line] of lines.entries()) {
    const mark = /^\s*(```|~~~)/.exec(line)?.[1] ?? '';
    const inside = !!fence;
    if (inside ? mark === fence : mark) fence = inside ? '' : mark;
    opaque.push(inside || !!mark);
    if (inside || mark) continue;
    const m = MARKER.exec(line);
    if (!m) {
      left ||= !!line && line.length - line.trimStart().length <= depth;
      continue;
    }
    const indent = m[1]!.length;
    if (found.length && !left && indent > depth + 1) continue; // a list inside an option
    left = false;
    const n = Number(m[3]);
    // Bold may open before the number and close later: `**1. Release** now`.
    const text = (m[2] && !m[4] && !m[5] ? m[2] : '') + (m[6] ?? '');
    if (n === 1) { found = [{ n, line: i, text }]; depth = indent; }
    else if (found.length && n === found.length + 1) found.push({ n, line: i, text });
    else found = [];
  }
  if (found.length < 2) return inline(lines, opaque);
  if (found.length > MOST) return [];
  let end = found[found.length - 1]!.line + 1;
  // An option goes on in the lines right below it and in indented ones.
  while (end < lines.length && (!lines[end] || opaque[end] || lines[end]!.startsWith('  ') || lines[end - 1])) end++;
  const tail = lines.slice(end).join('\n').trim();
  const before = lines.slice(0, found[0]!.line).filter(l => l).slice(-2).join('\n');
  if ([...tail].length > TAIL) return [];
  if (!found.some(o => RECOMMEND.test(o.text)) && !INTRO.test(before) && !ASK.test(tail)) return [];
  return finish(found.map(o => o.text || (lines[o.line + 1] ?? '')));
}

/** `**1)** wait, or **2)** go on?` in the last paragraph. */
function inline(lines: string[], opaque: boolean[]): Choice[] {
  let end = lines.length;
  while (end > 0 && !lines[end - 1]) end--;
  let start = end;
  while (start > 0 && lines[start - 1] && !opaque[start - 1]) start--;
  const text = lines.slice(start, end).join(' ');
  if (!text.includes('?') && !ASK.test(text)) return [];
  const marks = [...text.matchAll(/(?:^|[\s(*])\(?([0-9])\)\**\s+/g)]
    .map(m => ({ n: Number(m[1]), at: m.index, end: m.index + m[0].length }));
  const first = marks.findIndex((_, i) => marks.slice(i).every((m, j) => m.n === j + 1));
  if (first < 0 || marks.length - first < 2) return [];
  return finish(marks.slice(first).map((m, i, all) =>
    text.slice(m.end, all[i + 1]?.at ?? text.length).replace(/[\s,;(*]*(?:\bor)?[\s,;(*?]*$/, '')));
}

function finish(options: string[]): Choice[] {
  const out = options.map((text, i) => {
    const plain = text
      .replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1')
      .replace(/\*\*|__|`/g, '')
      .replace(/(^|\s)[*_](\S[^*_]*)[*_]([^A-Za-z0-9_]|$)/g, '$1$2$3');
    const label = plain
      .replace(/^\s*\(?recommended\)?\s*[:.,–—-]?\s*/i, '')
      .replace(/\s*[(,–—-]+\s*(?:my )?recommend(?:ed|ation)\)?/i, '');
    return { n: i + 1, label: shorten(label.trim()), recommended: RECOMMEND.test(plain) };
  });
  return out.every(o => o.label) ? out : [];
}

/** The first sentence, cut at a word when it is long. */
function shorten(text: string): string {
  const stop = [...text.matchAll(/[.:;]\s|\s[–—]\s/g)].find(m => [...text.slice(0, m.index)].length >= 4);
  const s = trim(stop ? text.slice(0, stop.index) : text);
  const letters = [...s];
  if (letters.length <= LABEL) return s;
  const cut = Math.max(letters.slice(0, LABEL).lastIndexOf(' '), LABEL / 2);
  return `${trim(letters.slice(0, cut).join(''))}…`;
}

const trim = (text: string) => text.replace(/[\s.:;,]+$/, '');

/** The message that picks `picked` (in the order they were picked) of `options`. */
export function answer(options: readonly Choice[], picked: readonly number[]): string {
  const [first, ...rest] = picked;
  if (!rest.length) {
    const label = options.find(o => o.n === first)?.label ?? '';
    // A cut label says less than the option the reply already holds.
    return label && !label.endsWith('…') ? `Do ${first}: ${label}` : `Do ${first}`;
  }
  const ascending = picked.every((n, i) => !i || n > picked[i - 1]!);
  if (!ascending) return `Do ${picked.join(', then ')}`;
  return `Do ${picked.slice(0, -1).join(', ')} and ${picked[picked.length - 1]}`;
}
