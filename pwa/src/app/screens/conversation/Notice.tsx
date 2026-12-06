// Notices (omp's custom messages: background job results, skill notices, …) as a card like the
// desktop transcript's: a one-line header (title, command or first line, exit code) that expands
// to the text with its wrapper blocks drawn as captioned sections. Long text is cut to a few lines
// until "Show all"; everything wraps inside the card.

import { type ReactNode, useState } from 'react';
import { type Segment, noticeBody, noticeHead, segments } from '../../transcript/markup.ts';

/** Short notices start open (the desktop's rule). */
const OPEN_BELOW = 400;
/** Deeper blocks render as plain text. */
const MAX_DEPTH = 3;
const CLAMP_LINES = 12;
const CLAMP_CHARS = 1200;
/** Leading and trailing blank lines. */
const EDGE_NEWLINES = /^\n+|\n+$/g;

export function NoticeCard({ kind, text }: { kind: string; text: string }): ReactNode {
  const [open, setOpen] = useState(text.length < OPEN_BELOW);
  const head = noticeHead(kind, text);
  const body = noticeBody(text);
  const title = (
    <span className="notice-title">
      <span className="notice-name">{head.title}</span>
      {head.exit !== null && <span className={`notice-exit${head.exit === 0 ? ' ok' : ''}`}>exit {head.exit}</span>}
    </span>
  );
  // A one-line notice is its header line: nothing to expand.
  if (body.trim() === head.detail) {
    return (
      <div className="notice-card">
        <div className="notice-head static">
          {title}
          <span className="notice-detail">{head.detail}</span>
        </div>
      </div>
    );
  }
  return (
    <div className="notice-card">
      <button type="button" className="notice-head" aria-expanded={open} onClick={() => setOpen((value) => !value)}>
        {title}
        {!open && head.detail !== null && <span className="notice-detail">{head.detail}</span>}
        <span className="notice-chevron" aria-hidden="true">
          ›
        </span>
      </button>
      {open && (
        <div className="notice-body">
          <Blocks text={body} depth={0} />
        </div>
      )}
    </div>
  );
}

/**
 * An agent message (omp's IRC) labelled like the desktop's card: `IRC ← <sender>` (`agent` is the
 * sending agent; `from` only a role such as `parent`) and the message's first line, expanding to
 * the whole text (cut until "Show all"). Short messages start open, like notices.
 */
export function IrcCard({
  from,
  agent,
  text,
  note,
}: {
  from: string | null;
  agent: string | null;
  text: string;
  note: string | null;
}): ReactNode {
  const [open, setOpen] = useState(text.length < OPEN_BELOW);
  const body = text.replace(EDGE_NEWLINES, '');
  const preview = body.split('\n', 1)[0] ?? '';
  const sender = agent ?? from;
  return (
    <div className="notice-card irc">
      <button type="button" className="notice-head" aria-expanded={open} onClick={() => setOpen((value) => !value)}>
        <span className="notice-title">
          <span className="chip warn irc-route">{sender === null ? 'IRC' : `IRC ← ${sender}`}</span>
        </span>
        {!open && preview !== '' && <span className="notice-detail">{preview}</span>}
        <span className="notice-chevron" aria-hidden="true">
          ›
        </span>
      </button>
      {open && (
        <div className="notice-body">
          <Clamped text={body} />
          {note !== null && <div className="muted small irc-note">{note}</div>}
        </div>
      )}
    </div>
  );
}

function Blocks({ text, depth }: { text: string; depth: number }): ReactNode {
  return segments(text).map((segment, index) => <Block key={index} segment={segment} depth={depth} />);
}

function Block({ segment, depth }: { segment: Segment; depth: number }): ReactNode {
  if (segment.type === 'text') return <Clamped text={segment.text.replace(EDGE_NEWLINES, '')} />;
  const attrs = segment.attrs.map(([key, value]) => (value === '' ? key : `${key} ${value}`)).join(' · ');
  const body = segment.body.replace(EDGE_NEWLINES, '');
  return (
    <section className="notice-tag">
      <header>
        <span>{segment.name.replace(/[-_]/g, ' ')}</span>
        {attrs !== '' && <span className="notice-attrs">{attrs}</span>}
      </header>
      {body.trim() !== '' && (
        <div className="notice-tag-body">
          {segment.name === 'output' || depth >= MAX_DEPTH ? <Clamped text={body} /> : <Blocks text={body} depth={depth + 1} />}
        </div>
      )}
    </section>
  );
}

/** `text` cut to its first lines (and characters) until "Show all". */
function Clamped({ text }: { text: string }): ReactNode {
  const [full, setFull] = useState(false);
  const lines = text.split('\n');
  const cut = lines.length > CLAMP_LINES || text.length > CLAMP_CHARS;
  const shown = full || !cut ? text : lines.slice(0, CLAMP_LINES).join('\n').slice(0, CLAMP_CHARS);
  return (
    <>
      <pre className="notice-pre">
        {shown}
        {!full && cut ? '…' : ''}
      </pre>
      {cut && (
        <button type="button" className="notice-more" onClick={() => setFull((value) => !value)}>
          {full ? 'Show less' : `Show all · ${lines.length} ${lines.length === 1 ? 'line' : 'lines'}`}
        </button>
      )}
    </>
  );
}
