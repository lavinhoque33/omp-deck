// Renders adapted transcript entries with the vendored collab-web renderers (Markdown, ToolView),
// plus the entries' images (fetched with `blob`, conversation/Images.tsx).
// Tool output and diffs render as text nodes inside the renderers; only the vendored Markdown's
// escaped output and highlighter output use innerHTML.

import { type ReactNode, memo, useEffect, useMemo, useState } from 'react';
import type { ToolRenderHost } from '../../vendor/omp-collab/tool-render/index.ts';
import { ToolView } from '../../vendor/omp-collab/tool-render/index.ts';
import { Markdown } from '../../vendor/omp-collab/transcript/Markdown.tsx';
import '../../vendor/omp-collab/transcript/transcript.css';
import { highlightReady, loadHighlight, onHighlightReady } from '../highlight.ts';
import { type ReplyImage, type TranscriptEntry, outReply } from '../transcript/adapter.ts';
import { splitReply, type ReplyPart } from '../transcript/previews.ts';
import type { ReplySlots } from '../transcript/reply-slots.ts';
import { age, tokens } from '../ui/format.ts';
import { Prose } from '../ui/Prose.tsx';
import { type ImageSource, ImageStrip, ReplyPreview } from './conversation/Images.tsx';
import { IrcCard, NoticeCard } from './conversation/Notice.tsx';

/** Keep a single Markdown document so inline images retain their enclosing directives and formatting. */
function Reply({ text, previews, source }: { text: string; previews: readonly ReplyImage[] | undefined; source: ImageSource | null }): ReactNode {
  const parts = useMemo(() => source && previews?.length ? splitReply(text, previews) : null, [text, previews, source]);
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

export function TranscriptList({
  entries,
  busy,
  host,
  now,
  source,
}: {
  entries: readonly TranscriptEntry[];
  /** The session is working: the last turn's unanswered calls are still running. */
  busy: boolean;
  host: ToolRenderHost;
  now: number;
  /** Where the entries' images are fetched from (null: not fetchable). */
  source: ImageSource | null;
}): ReactNode {
  const epoch = useHighlightEpoch();
  const lastAssistant = entries.findLastIndex((entry) => entry.kind === 'assistant');
  return (
    <div key={epoch}>
      {entries.map((entry, index) => (
        <Entry key={entry.key} entry={entry} running={busy && index === lastAssistant} host={host} now={now} source={source} />
      ))}
    </div>
  );
}

function FoldedProse({ text, className, label }: { text: string; className: string; label: ReactNode }): ReactNode {
  const [open, setOpen] = useState(false);
  return (
    <details className={className} onToggle={event => setOpen(event.currentTarget.open)}>
      <summary className={className === 'notice' ? 'marker' : undefined}>{label}</summary>
      {open && <Prose text={text} />}
    </details>
  );
}

const Entry = memo(function Entry({
  entry,
  running,
  host,
  now,
  source,
}: {
  entry: TranscriptEntry;
  running: boolean;
  host: ToolRenderHost;
  now: number;
  source: ImageSource | null;
}): ReactNode {
  switch (entry.kind) {
    case 'user': {
      const content = entry.message.content;
      const text =
        typeof content === 'string' ? content : content.map((block) => (block.type === 'text' ? block.text : '')).join('\n');
      return (
        <div className={`user${entry.fromAgent ? ' from-agent' : ''}`}>
          {entry.fromAgent && <div className="speaker">From agent</div>}
          <Markdown text={text} />
          <ImageStrip images={entry.images} source={source} />
        </div>
      );
    }
    case 'assistant': {
      const model = entry.message.model.length > 0 ? entry.message.model : null;
      const at = entry.message.timestamp > 0 ? age(entry.message.timestamp, now) : null;
      return (
        <div className="turn">
          <div className="speaker">
            ✳ OMP{model !== null ? ` · ${model.slice(model.lastIndexOf('/') + 1)}` : ''}
            {at !== null ? ` · ${at === 'now' ? 'just now' : `${at} ago`}` : ''}
          </div>
          {entry.message.content.map((block, index) => {
            switch (block.type) {
              case 'text':
                return (
                  <div className="answer" key={index}>
                    <Reply text={block.text} previews={entry.previews.get(index)} source={source} />
                  </div>
                );
              case 'thinking':
                return (
                  <FoldedProse className="thinking" key={index} label="Thinking" text={block.thinking} />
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
                  <div key={index}>
                    <ToolView
                      name={block.name}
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
          <ToolView name={entry.result.toolName} argsComplete={false} result={entry.result} host={host} />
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
      return <div className="marker">Model → {entry.model}</div>;
    case 'error':
      return <div className="notice error">{entry.message}</div>;
    case 'exit':
      return <div className="marker">Session ended · {entry.reason}</div>;
    case 'unknown':
      return <div className="marker">A newer kind of entry ({entry.name})</div>;
  }
});
