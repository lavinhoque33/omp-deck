import { memo, useMemo, useState } from 'react';
import { Markdown, renderInlineProse } from '../../vendor/omp-collab/transcript/Markdown.tsx';
import '../../vendor/omp-collab/transcript/transcript.css';
import { SourceCopy } from '../transcript/DrawingPreview.tsx';
import './prose.css';

export const Prose = memo(function Prose({ text }: { text: string }) {
  return <div className="prose"><Markdown text={text} proseOnly /></div>;
});

/** Emphasis and code in labels; links become inert text, even inside a button. */
export const InlineProse = memo(function InlineProse({ text }: { text: string }) {
  const html = useMemo(() => renderInlineProse(text), [text]);
  return <span className="prose-inline" dangerouslySetInnerHTML={{ __html: html }} />;
});

/** Raw mode exposes the original source, without normalizing whitespace. */
export function ProsePreview({ text, maxLines }: { text: string; maxLines?: number }) {
  const [raw, setRaw] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const lines = useMemo(() => maxLines === undefined ? null : text.replace(/\n+$/, '').split('\n'), [text, maxLines]);
  const hidden = lines === null || maxLines === undefined || lines.length <= maxLines + 1 ? 0 : lines.length - maxLines;
  const clipped = hidden > 0 && !expanded;
  const shown = clipped && lines ? lines.slice(0, maxLines).join('\n') : text;
  return (
    <div className="prose-preview">
      <div className="prose-modes" role="group" aria-label="Document display">
        <button className="prose-action" type="button" aria-pressed={!raw} onClick={() => setRaw(false)}>Preview</button>
        <button className="prose-action" type="button" aria-pressed={raw} onClick={() => setRaw(true)}>Raw</button>
        <SourceCopy source={text} onUnavailable={() => { setRaw(true); setExpanded(true); }} />
      </div>
      {raw ? (
        <pre className="prose-source">{shown}</pre>
      ) : (
        <Prose text={shown} />
      )}
      {hidden > 0 && (
        <button className="prose-action" type="button" aria-expanded={expanded} onClick={() => setExpanded(value => !value)}>
          {expanded ? 'Collapse' : `⋯ ${hidden} more lines`}
        </button>
      )}
    </div>
  );
}
