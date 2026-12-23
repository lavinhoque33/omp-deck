// Renders adapted transcript entries with the vendored collab-web renderers (Markdown, ToolView),
// plus the entries' images (fetched with `blob`, conversation/Images.tsx).
// Tool output and diffs render as text nodes inside the renderers; only the vendored Markdown's
// escaped output and highlighter output use innerHTML.

import { type ReactNode, memo, useCallback, useEffect, useMemo, useReducer, useRef, useState } from 'react';
import type { ToolRenderHost } from '../../vendor/omp-collab/tool-render/index.ts';
import { ToolView } from '../../vendor/omp-collab/tool-render/index.ts';
import { Markdown } from '../../vendor/omp-collab/transcript/Markdown.tsx';
import '../../vendor/omp-collab/transcript/transcript.css';
import { highlightReady, loadHighlight, onHighlightReady } from '../highlight.ts';
import { type ReplyImage, type TranscriptEntry, outReply } from '../transcript/adapter.ts';
import { splitReply, type ReplyPart } from '../transcript/previews.ts';
import type { ReplySlots } from '../transcript/reply-slots.ts';
import { type Work, type WorkPart, type WorkRun, findWork, workTime } from '../transcript/work.ts';
import { age, tokens } from '../ui/format.ts';
import { type Preferences, usePreferences } from '../preferences.ts';
import { Prose } from '../ui/Prose.tsx';
import { type ImageSource, ImageStrip, ReplyPreview } from './conversation/Images.tsx';
import { IrcCard, NoticeCard } from './conversation/Notice.tsx';

/** Keep a single Markdown document so inline images retain their enclosing directives and formatting. */
function Reply({ text, previews, source }: { text: string; previews: readonly ReplyImage[] | undefined; source: ImageSource | null }): ReactNode {
  const parts = useMemo(() => source && previews?.length ? splitReply(text, previews) : null, [text, previews, source]);
  const { markdown } = usePreferences();
  if (!markdown) return <div className="message-source">{parts && source ? parts.map((part, index) =>
    part.kind === 'text' ? part.text : <ReplyPreview key={index} preview={part.preview} source={source} />) : text}</div>;
  if (source === null || !parts?.some(part => part.kind === 'image')) return <Markdown text={text} />;
  return <SlottedReply parts={parts} source={source} />;
}

function SlottedReply({ parts, source }: { parts: readonly ReplyPart[]; source: ImageSource }): ReactNode {
  const [prefix] = useState(() => `ompimage${crypto.getRandomValues(new Uint32Array(4)).join('-')}`);
  const reply = useMemo(() => {
    const original: Map<number, { source: string; alt: string }> = new Map();
    const markedText = parts.map((part, index) => {
      if (part.kind === 'text') return part.text;
      original.set(index, { source: part.source, alt: part.preview.alt });
      return `\uE000${prefix}${index}\uE001`;
    }).join('');
    const slots: ReplySlots = {
      prefix,
      original,
      render: index => {
        const part = parts[index];
        return part?.kind === 'image'
          ? <ReplyPreview key={JSON.stringify([part.preview.line, part.preview.start, part.preview.end, part.source])} preview={part.preview} source={source} />
          : null;
      },
    };
    return { markedText, slots };
  }, [parts, source, prefix]);
  return <Markdown text={reply.markedText} replySlots={reply.slots} />;
}

/** Bumps once highlight.js is installed so code blocks render again, highlighted. */
function useHighlightEpoch(): number {
  const [epoch, setEpoch] = useState(highlightReady() ? 1 : 0);
  useEffect(() => {
    if (highlightReady()) return;
    const off = onHighlightReady(() => setEpoch(1));
    loadHighlight().catch(() => undefined);
    return off;
  }, []);
  return epoch;
}

const NO_WORK: Work = { runs: [], parts: [] };

/** Which runs are folded: finished ones, unless the reader opened them or was in the middle of one. */
function useFolds(work: Work, following: () => boolean): { closed: ReadonlySet<string>; toggle: (key: string) => void; touch: (key: string) => void } {
  const [, redraw] = useReducer((count: number) => count + 1, 0);
  const state = useRef({ chosen: new Map<string, boolean>(), running: new Set<string>(), held: new Set<string>() }).current;
  // At the end of the conversation folding moves nothing the reader is looking at.
  const free = following();
  if (free) state.held.clear();
  const closed = new Set<string>();
  for (const run of work.runs) {
    if (!run.done) state.running.add(run.key);
    else if (state.running.delete(run.key) && !free) state.held.add(run.key);
    if (run.done && !(state.chosen.get(run.key) ?? state.held.has(run.key))) closed.add(run.key);
  }
  const toggle = useCallback((key: string) => {
    const open = state.chosen.get(key) ?? state.held.has(key);
    state.chosen.set(key, !open);
    redraw();
  }, [state]);
  /** Something inside a running run was opened: it stays open when it finishes. */
  const touch = useCallback((key: string) => {
    if (state.running.has(key)) state.chosen.set(key, true);
  }, [state]);
  return { closed, toggle, touch };
}

function WorkLine({ run, closed, onToggle }: { run: WorkRun; closed: boolean; onToggle: (key: string) => void }): ReactNode {
  const steps = run.tools === 1 ? run.name : `${run.tools} steps`;
  return (
    <button type="button" className="work-line" aria-expanded={!closed} onClick={() => onToggle(run.key)}>
      <svg aria-hidden="true" width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
        <path d="m6 4 4 4-4 4" />
      </svg>
      {run.ms !== null && <strong>Worked for {workTime(run.ms)}</strong>}
      <span className={run.ms === null ? 'work-steps lead' : 'work-steps'}>{steps}</span>
      {run.edits !== null && run.edits.added + run.edits.removed > 0 && <>
        <span className="work-added">+{run.edits.added}</span>
        <span className="work-removed">−{run.edits.removed}</span>
      </>}
      {run.failed > 0 && <span className="work-removed">{run.failed} failed</span>}
    </button>
  );
}

export function TranscriptList({
  entries,
  busy,
  host,
  now,
  source,
  following = () => false,
}: {
  entries: readonly TranscriptEntry[];
  /** The session is working: the last turn's unanswered calls are still running. */
  busy: boolean;
  host: ToolRenderHost;
  now: number;
  /** Where the entries' images are fetched from (null: not fetchable). */
  source: ImageSource | null;
  /** Whether the reader is at the end, following new entries. */
  following?: () => boolean;
}): ReactNode {
  const epoch = useHighlightEpoch();
  const { foldWork } = usePreferences();
  const work = useMemo(() => (foldWork ? findWork(entries) : NO_WORK), [entries, foldWork]);
  const { closed, toggle, touch } = useFolds(work, following);
  const lastAssistant = entries.findLastIndex((entry) => entry.kind === 'assistant');
  return (
    <div className="transcript-list" key={epoch} onClickCapture={event => {
      const run = event.target instanceof Element ? event.target.closest('[data-work]')?.getAttribute('data-work') : null;
      if (run) touch(run);
    }}>
      {entries.map((entry, index) => {
        const parts = work.parts[index];
        return (
          <Entry key={entry.key} entry={entry} running={busy && index === lastAssistant} host={host} now={now} source={source}
            work={parts} closed={parts?.filter(part => closed.has(part.run.key)).map(part => part.run.key).join(' ') ?? ''} onToggle={toggle} />
        );
      })}
    </div>
  );
}

function FoldedProse({ text, className, label }: { text: string; className: string; label: ReactNode }): ReactNode {
  const { thinking, markdown } = usePreferences();
  const [open, setOpen] = useState(className === 'thinking' && thinking);
  return (
    <details className={className} open={open} onToggle={event => setOpen(event.currentTarget.open)}>
      <summary className={className === 'notice' ? 'marker' : undefined}>{label}</summary>
      {open && (markdown ? <Prose text={text} /> : <div className="message-source">{text}</div>)}
    </details>
  );
}

function expandedTool(prefs: Preferences, name: string, completed: boolean) {
  if (completed && prefs.collapse) return false;
  return name === 'task' ? prefs.tasks : prefs.tools === 'Expanded';
}

function Timestamp({ at, now }: { at: number; now: number }) {
  const { timestamps } = usePreferences();
  const [shown, setShown] = useState(false);
  if (at <= 0 || timestamps === 'Hidden') return null;
  const label = age(at, now);
  if (timestamps === 'On demand') return <button type="button" className="speaker-age" aria-label="Show timestamp"
    aria-pressed={shown} onClick={() => setShown(!shown)}>{shown ? new Date(at).toLocaleString() : 'Time'}</button>;
  return <span className="speaker-age">{label === 'now' ? 'just now' : `${label} ago`}</span>;
}

const Entry = memo(function Entry({
  entry,
  running,
  host,
  now,
  source,
  work,
  closed,
  onToggle,
}: {
  entry: TranscriptEntry;
  running: boolean;
  host: ToolRenderHost;
  now: number;
  source: ImageSource | null;
  /** The runs of work this entry has a part in, and the keys of the folded ones. */
  work: readonly WorkPart[] | undefined;
  closed: string;
  onToggle: (key: string) => void;
}): ReactNode {
  const prefs = usePreferences();
  const folded = closed === '' ? [] : closed.split(' ');
  const lineAt = (part: WorkPart | undefined, block: number) => part?.starts && part.run.done && part.from === block
    ? <WorkLine key={`work-${part.run.key}`} run={part.run} closed={folded.includes(part.run.key)} onToggle={onToggle} />
    : null;
  if (entry.kind !== 'assistant' && work?.[0] !== undefined) {
    const part = work[0];
    const hidden = folded.includes(part.run.key);
    return <>
      {lineAt(part, 0)}
      {hidden
        ? entry.kind === 'tool_result' && <ImageStrip images={entry.images} source={source} />
        : <Entry entry={entry} running={running} host={host} now={now} source={source} work={undefined} closed="" onToggle={onToggle} />}
    </>;
  }
  switch (entry.kind) {
    case 'user': {
      const content = entry.message.content;
      const text =
        typeof content === 'string' ? content : content.map((block) => (block.type === 'text' ? block.text : '')).join('\n');
      return (
        <div className={`user${entry.fromAgent ? ' from-agent' : ''}`}>
          {entry.fromAgent && <div className="speaker">From agent</div>}
          {prefs.markdown ? <Markdown text={text} /> : <div className="message-source">{text}</div>}
          {prefs.timestamps === 'On demand' && <Timestamp at={entry.message.timestamp} now={now} />}
          <ImageStrip images={entry.images} source={source} />
        </div>
      );
    }
    case 'assistant': {
      const model = entry.message.model.length > 0 ? entry.message.model : null;
      // Work that began in an earlier entry and is folded there leaves only its pictures here.
      const whole = work?.[0];
      if (whole !== undefined && !whole.starts && whole.to === entry.message.content.length && whole.from === 0 && folded.includes(whole.run.key)) {
        return [...entry.images].map(([id, images]) => <ImageStrip key={id} images={images} source={source} />);
      }
      return (
        <div className="turn">
          <div className="speaker">
            OMP{prefs.labels && model !== null && <span className="speaker-model"> · {model.slice(model.lastIndexOf('/') + 1)}</span>}
            <Timestamp at={entry.message.timestamp} now={now} />
          </div>
          {entry.message.content.map((block, index) => {
            const part = work?.find(part => part.from <= index && index < part.to);
            const line = lineAt(part, index);
            if (part !== undefined && folded.includes(part.run.key)) {
              const images = block.type === 'toolCall' ? entry.images.get(block.id) : undefined;
              return line === null && images === undefined ? null
                : <div key={index}>{line}<ImageStrip images={images ?? []} source={source} /></div>;
            }
            const step = part === undefined ? undefined : part.run.key;
            switch (block.type) {
              case 'text':
                return (
                  <div className="answer" key={index}>
                    <Reply text={block.text} previews={entry.previews.get(index)} source={source} />
                  </div>
                );
              case 'thinking':
                return (
                  <div key={index} data-work={step}>
                    {line}
                    <FoldedProse className="thinking" label="Thinking" text={block.thinking} />
                  </div>
                );
              case 'toolCall': {
                const result = entry.results.get(block.id);
                const info = entry.calls.get(block.id);
                const reply = info?.complete === false ? null : outReply(block, result);
                if (reply !== null) {
                  return (
                    <div className="answer" key={index}>
                      <Reply text={reply} previews={entry.previews.get(index)} source={source} />
                    </div>
                  );
                }
                return (
                  <div key={index} data-work={step}>
                    {line}
                    <ToolView
                      name={block.name}
                      key={prefs.collapse && result !== undefined ? 'complete' : 'tool'}
                      defaultOpen={expandedTool(prefs, block.name, result !== undefined)}
                      args={block.arguments}
                      argsComplete={info?.complete}
                      result={result}
                      running={result === undefined && running}
                      intent={block.intent}
                      host={host}
                    />
                    {info !== undefined && !info.complete && <div className="tool-fallback">{info.summary}</div>}
                    <ImageStrip images={entry.images.get(block.id) ?? []} source={source} />
                  </div>
                );
              }
              default:
                return null;
            }
          })}
        </div>
      );
    }
    case 'tool_result':
      return (
        <>
          <ToolView name={entry.result.toolName} defaultOpen={expandedTool(prefs, entry.result.toolName, true)} argsComplete={false} result={entry.result} host={host} />
          <ImageStrip images={entry.images} source={source} />
        </>
      );
    case 'notice':
      return <NoticeCard kind={entry.noticeKind} text={entry.text} />;
    case 'irc':
      return <IrcCard from={entry.from} agent={entry.agent} text={entry.text} note={entry.note} />;
    case 'compaction':
      return (
        <FoldedProse className="notice" text={entry.summary} label={
          <>
            Context compacted
            {entry.tokensBefore !== null ? ` · ${tokens(entry.tokensBefore)}` : ''}
            {entry.tokensAfter !== null ? ` → ${tokens(entry.tokensAfter)}` : ''}
          </>
        } />
      );
    case 'model_change':
      return prefs.labels ? <div className="marker">Model → {entry.model}</div> : null;
    case 'error':
      return <div className="notice error">{entry.message}</div>;
    case 'exit':
      return <div className="marker">Session ended · {entry.reason}</div>;
    case 'unknown':
      return <div className="marker">A newer kind of entry ({entry.name})</div>;
  }
});
