// Message text helpers for notices: XML-ish wrapper blocks (`<system-notice>…</system-notice>`,
// `<output>…</output>`) and a notice's one-line headline. Mirrors deck-core `agents::markup`:
// a block is recognised only where omp writes one — the opening tag alone on its line, the closing
// tag alone on a later line, outside fenced code; the one-line forms `<name attrs>body</name>` and
// `<name attrs/>` count too. Names are lowercase (`[a-z][a-z0-9_-]*`), so JSX-ish prose like
// `<Tooltip>` stays text, and an opening tag without its closing line is text as well.

export interface Tagged {
  name: string;
  /** Attribute values verbatim (no entity decoding); a bare attribute has an empty value. */
  attrs: [string, string][];
  /** Text between the tag lines. */
  body: string;
}

/** Text outside any block (never blank), or one top-level block (nested blocks stay in its body). */
export type Segment = { type: 'text'; text: string } | ({ type: 'tag' } & Tagged);

type Form = { kind: 'block' } | { kind: 'inline'; body: string } | { kind: 'empty' };

interface Open {
  name: string;
  attrs: [string, string][];
  form: Form;
}

const NAME = /^[a-z][a-z0-9_-]*$/;
const MARKDOWN_TAGS = /^(?:details|summary|advisory|span|text|svg|img)$/;

/** A trimmed line that is an opening tag. */
function openTag(line: string): Open | null {
  if (!line.startsWith('<')) return null;
  const rest = line.slice(1);
  const nameEnd = rest.search(/[\s>/]/);
  const name = nameEnd < 0 ? rest : rest.slice(0, nameEnd);
  if (!NAME.test(name) || MARKDOWN_TAGS.test(name)) return null;
  let s = rest.slice(name.length);
  const attrs: [string, string][] = [];
  for (;;) {
    s = s.trimStart();
    if (s.startsWith('/>')) return s.length === 2 ? { name, attrs, form: { kind: 'empty' } } : null;
    if (s.startsWith('>')) {
      const after = s.slice(1);
      if (after.length === 0) return { name, attrs, form: { kind: 'block' } };
      const close = `</${name}>`;
      return after.endsWith(close) ? { name, attrs, form: { kind: 'inline', body: after.slice(0, -close.length) } } : null;
    }
    const keyEnd = s.search(/[\s='"<>/]/);
    if (keyEnd === 0) return null;
    const key = keyEnd < 0 ? s : s.slice(0, keyEnd);
    if (key === '') return null;
    s = s.slice(key.length);
    let value = '';
    if (s.startsWith('=')) {
      const v = s.slice(1);
      const quote = v[0];
      if (quote === '"' || quote === "'") {
        const close = v.indexOf(quote, 1);
        if (close < 0) return null;
        value = v.slice(1, close);
        s = v.slice(close + 1);
      } else {
        const end = v.search(/[\s>]/);
        if (end === 0) return null;
        value = end < 0 ? v : v.slice(0, end);
        s = v.slice(value.length);
      }
    }
    attrs.push([key, value]);
  }
}

/** The name of a trimmed `</name>` line. */
function closingName(line: string): string | null {
  if (!line.startsWith('</') || !line.endsWith('>')) return null;
  const name = line.slice(2, -1).trimEnd();
  return NAME.test(name) ? name : null;
}

/** The index just past the line starting at `pos` (its `\n` included). */
function lineEnd(text: string, pos: number): number {
  const nl = text.indexOf('\n', pos);
  return nl < 0 ? text.length : nl + 1;
}

/** Fenced-code state: the fence character and its run length while inside one. */
type Fence = { open: [string, number] | null };

/** Advances the fence state over `line`; true when the line is a fence or inside one. */
function inFence(fence: Fence, line: string): boolean {
  const l = line.trimStart();
  const run = (c: string) => {
    let n = 0;
    while (l[n] === c) n += 1;
    return n;
  };
  if (fence.open !== null) {
    const [c, n] = fence.open;
    const r = run(c);
    if (r >= n && l.slice(r).trim() === '') fence.open = null;
    return true;
  }
  for (const c of ['`', '~']) {
    const r = run(c);
    if (r >= 3) {
      fence.open = [c, r];
      return true;
    }
  }
  return false;
}

/** From `from` (a line start), the `</name>` line closing a block opened just before it: [its start, its end]. */
function closeTag(text: string, from: number, name: string): [number, number] | null {
  let depth = 0;
  const fence: Fence = { open: null };
  let pos = from;
  while (pos < text.length) {
    const end = lineEnd(text, pos);
    const line = text.slice(pos, end);
    if (!inFence(fence, line)) {
      const l = line.trim();
      if (closingName(l) === name) {
        if (depth === 0) return [pos, end];
        depth -= 1;
      } else {
        const open = openTag(l);
        if (open !== null && open.form.kind === 'block' && open.name === name) depth += 1;
      }
    }
    pos = end;
  }
  return null;
}

/** `text` split into top-level wrapper blocks and the text around them. */
export function segments(text: string): Segment[] {
  const out: Segment[] = [];
  const pushText = (t: string) => {
    if (t.trim() !== '') out.push({ type: 'text', text: t });
  };
  const fence: Fence = { open: null };
  let textStart = 0;
  let pos = 0;
  while (pos < text.length) {
    const end = lineEnd(text, pos);
    const line = text.slice(pos, end);
    const open = inFence(fence, line) ? null : openTag(line.trim());
    if (open !== null) {
      let found: [string, number] | null = null;
      if (open.form.kind === 'block') {
        const close = closeTag(text, end, open.name);
        if (close !== null) found = [text.slice(end, close[0]), close[1]];
      } else {
        found = [open.form.kind === 'inline' ? open.form.body : '', end];
      }
      if (found !== null) {
        pushText(text.slice(textStart, pos));
        out.push({ type: 'tag', name: open.name, attrs: open.attrs, body: found[0] });
        textStart = found[1];
        pos = found[1];
        continue;
      }
    }
    pos = end;
  }
  pushText(text.slice(textStart));
  return out;
}

/** Tool diagnostics and approvals always preserve literal source, even inside a notice. */
export function isLiteralNoticeTag(name: string): boolean {
  return /^(?:output|stdout|stderr|(?:command|shell|bash)(?:-output)?|logs?|errors?|diagnostics?|code|json|diff|patch|approval)$/.test(name);
}

function noticeWrapper(text: string): Tagged | null {
  const all = segments(text);
  const only = all[0];
  return all.length === 1 && only?.type === 'tag' ? only : null;
}

/** The text a notice shows: the body of a notice that is one wrapper block as a whole (its caption is the card's title). */
export function noticeBody(text: string): string {
  return noticeWrapper(text)?.body ?? text;
}

export function noticePresentation(kind: string, text: string) {
  const wrapper = noticeWrapper(text);
  const body = wrapper?.body ?? text;
  const head = headline(kind, body);
  const literal = (wrapper !== null && isLiteralNoticeTag(wrapper.name)) || isLiteralNoticeTag(kind)
    || /^(?:async-result|background-job(?:-result)?)$/.test(kind)
    || body.trimStart().startsWith('Background job ');
  const task = wrapper?.name === 'task-result' || wrapper?.name === 'task-progress' ? wrapper : null;
  return { head, body, literal, task };
}

export interface NoticeHead {
  title: string;
  /** One line under the title (the card truncates it); null: nothing worth a line. */
  detail: string | null;
  /** The exit code a background job reports, if any. */
  exit: number | null;
}

const BACKGROUND_JOB = /^Background job (\S+?)(?: \((.*)\))? has completed\b/;
const EXIT_CODE = /\[exit code (\d+)\]|Command exited with code (\d+)/g;
const DETAIL_MAX = 240;

/** "async-notify" → "Async notify". */
function humanize(kind: string): string {
  const words = kind.replace(/[-_:]+/g, ' ').trim();
  return words.length === 0 ? 'Notice' : words[0]?.toUpperCase() + words.slice(1);
}

/** A notice's headline: a background job's id, command and exit code, else its kind and first line. */
export function noticeHead(kind: string, text: string): NoticeHead {
  return headline(kind, noticeBody(text));
}

function headline(kind: string, body: string): NoticeHead {
  const lines = body.split('\n');
  const first = lines.find((line) => line.trim() !== '' && openTag(line.trim()) === null && closingName(line.trim()) === null)?.trim() ?? null;
  const job = first === null ? null : BACKGROUND_JOB.exec(first);
  if (job !== null) {
    let exit: number | null = null;
    for (const m of body.matchAll(EXIT_CODE)) exit = Number(m[1] ?? m[2]);
    return { title: `Background job ${job[1]}`, detail: job[2]?.slice(0, DETAIL_MAX) ?? null, exit };
  }
  return { title: humanize(kind), detail: first === null ? null : first.slice(0, DETAIL_MAX), exit: null };
}
