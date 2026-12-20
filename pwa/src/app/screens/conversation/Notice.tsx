// Notices (omp's custom messages: background job results, skill notices, …) as a card like the
// desktop transcript's: a one-line header (title, command or first line, exit code) that expands
// to the text with its wrapper blocks drawn as captioned sections. Long text is cut to a few lines
// until "Show all"; everything wraps inside the card.

import { type ReactNode, useState } from 'react';
import { type Segment, type Tagged, isLiteralNoticeTag, noticePresentation, segments } from '../../transcript/markup.ts';
import { fanOutReplies, forwardedReply, isLiteralResult } from '../../transcript/prose.ts';
import { InlineProse, Prose } from '../../ui/Prose.tsx';
import { AgentFacts } from '../../transcript/AgentFacts.tsx';

/** Short notices start open (the desktop's rule). */
const OPEN_BELOW = 400;
/** Deeper blocks render as plain text. */
const MAX_DEPTH = 3;
const CLAMP_LINES = 12;
const CLAMP_CHARS = 1200;
/** Leading and trailing blank lines. */
const EDGE_NEWLINES = /^\n+|\n+$/g;

function TaskFacts({ task }: { task: Tagged }): ReactNode {
  const attr = (name: string) => task.attrs.find(([key]) => key === name)?.[1];
  return <AgentFacts id={attr('id') ?? null} model={attr('model')} thinking={attr('thinking') ?? attr('thinkingLevel')} />;
}

export function NoticeCard({ kind, text }: { kind: string; text: string }): ReactNode {
  const [open, setOpen] = useState(text.length < OPEN_BELOW);
  const { head, body, literal, task } = noticePresentation(kind, text);
  const agent = task?.attrs.find(([key]) => key === 'id')?.[1] ?? /^Background job (\S+)$/.exec(head.title)?.[1];
  const forwarded = !literal && (kind === 'ompdeck-wait' || kind === 'ompdeck-watch');
  const raw = literal || (!forwarded && isLiteralResult(body));
  const title = (
    <span className="notice-title">
      <span className="notice-name">{head.title}</span>
      {task ? <><span>{agent}</span><TaskFacts task={task} /></> : agent && <AgentFacts id={agent} />}
      {head.exit !== null && <span className={`notice-exit${head.exit === 0 ? ' ok' : ''}`}>exit {head.exit}</span>}
    </span>
  );
  // A one-line notice is its header line: nothing to expand.
  if (head.detail !== null && body.trim() === head.detail) {
    return (
      <div className="notice-card">
        <div className="notice-head static">
          {title}
          <div className="notice-detail">
            {raw || forwarded ? head.detail : <Prose text={body} />}
          </div>
        </div>
      </div>
    );
  }
  return (
    <div className="notice-card">
      <button type="button" className="notice-head" aria-expanded={open} onClick={() => setOpen((value) => !value)}>
        {title}
        {!open && head.detail !== null && (
          <span className="notice-detail">{raw || forwarded ? head.detail : <InlineProse text={head.detail} />}</span>
        )}
        <span className="notice-chevron" aria-hidden="true">
          ›
        </span>
      </button>
      {open && (
        <div className="notice-body">
          {raw || forwarded ? <Clamped text={body} literal={raw} forwarded={forwarded} /> : <Blocks text={body} depth={0} />}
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
          <AgentFacts id={sender} />
        </span>
        {!open && preview !== '' && <span className="notice-detail"><InlineProse text={preview} /></span>}
        <span className="notice-chevron" aria-hidden="true">
          ›
        </span>
      </button>
      {open && (
        <div className="notice-body">
          <Clamped text={body} />
          {note !== null && <div className="muted small irc-note"><InlineProse text={note} /></div>}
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
  const task = segment.name === 'task-result' || segment.name === 'task-progress';
  const attrs = segment.attrs
    .filter(([key]) => !task || (key !== 'model' && key !== 'thinking' && key !== 'thinkingLevel'))
    .map(([key, value]) => (value === '' ? key : `${key} ${value}`)).join(' · ');
  const body = segment.body.replace(EDGE_NEWLINES, '');
  return (
    <section className="notice-tag">
      <header>
        <span>{segment.name.replace(/[-_]/g, ' ')}</span>
        {attrs !== '' && <span className="notice-attrs">{attrs}</span>}
        {task && <TaskFacts task={segment} />}
      </header>
      {body.trim() !== '' && (
        <div className="notice-tag-body">
          {isLiteralNoticeTag(segment.name) || depth >= MAX_DEPTH ? <Clamped text={body} literal /> : <Blocks text={body} depth={depth + 1} />}
        </div>
      )}
    </section>
  );
}

/** `text` cut to its first lines (and characters) until "Show all". */
function Clamped({ text, literal, forwarded }: { text: string; literal?: boolean; forwarded?: boolean }): ReactNode {
  const [full, setFull] = useState(false);
  const lines = text.split('\n');
  const cut = lines.length > CLAMP_LINES || text.length > CLAMP_CHARS;
  const clipped = !full && cut;
  const shown = clipped ? lines.slice(0, CLAMP_LINES).join('\n').slice(0, CLAMP_CHARS) : text;
  // Classify the whole envelope even when displaying a prefix, so a hidden
  // truncation marker or approval field cannot turn an incomplete reply into prose.
  const reply = forwarded ? forwardedReply(text) : null;
  const visibleBody = reply === null ? '' : shown.slice(reply.header.length + 2);
  const fanOut = reply?.header.startsWith('Fan-out ') ? fanOutReplies(reply.body) : null;
  return (
    <>
      {reply && visibleBody !== '' && (fanOut === null || (!clipped && fanOut.length > 0)) ? (
        <>
          <pre className="notice-pre">{reply.header}</pre>
          {fanOut?.length ? fanOut.map(({ header, body, prose }, index) => (
            <section className="notice-reply" key={index}>
              <pre className="notice-pre">{header}</pre>
              {prose ? <Prose text={body} /> : <pre className="notice-pre">{body}</pre>}
            </section>
          )) : <Prose text={visibleBody} />}
          {clipped && '…'}
        </>
      ) : literal || forwarded || isLiteralResult(text) ? (
        <pre className="notice-pre">{shown}{clipped ? '…' : ''}</pre>
      ) : (
        <><Prose text={shown} />{clipped && '…'}</>
      )}
      {cut && (
        <button type="button" className="notice-more" aria-expanded={full} onClick={() => setFull((value) => !value)}>
          {full ? 'Show less' : `Show all · ${lines.length} ${lines.length === 1 ? 'line' : 'lines'}`}
        </button>
      )}
    </>
  );
}
