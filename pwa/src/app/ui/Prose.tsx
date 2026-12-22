import { memo, type ReactNode, useMemo, useState } from 'react';
import { Markdown, renderInlineProse } from '../../vendor/omp-collab/transcript/Markdown.tsx';
import '../../vendor/omp-collab/transcript/transcript.css';
import { SourceCopy } from '../transcript/DrawingPreview.tsx';
import { linkParts } from './links.ts';
import './prose.css';

export const Prose = memo(function Prose({ text }: { text: string }) {
  return <div className="prose"><Markdown text={text} proseOnly /></div>;
});

/** Emphasis and code in labels. Links stay inert text unless `links` is set, which a button's label must not. */
export const InlineProse = memo(function InlineProse({ text, links = false }: { text: string; links?: boolean }) {
  const html = useMemo(() => renderInlineProse(text, links), [text, links]);
  return <span className="prose-inline" dangerouslySetInnerHTML={{ __html: html }} />;
});

export function TextLink({ href, children }: { href: string; children: ReactNode }): ReactNode {
  return <a href={href} target="_blank" rel="noopener noreferrer">{children}</a>;
}

/** The links of an option, below its button: a link inside a button does not open everywhere. */
export function OptionLinks({ texts }: { texts: readonly (string | null)[] }): ReactNode {
  const links = texts.flatMap((text) => linkParts(text ?? '').filter((part) => part.href !== undefined));
  return links.length > 0 && (
    <span className="ui-option-links">{links.map((link, index) => <TextLink key={index} href={link.href!}>{link.text}</TextLink>)}</span>
  );
}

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
        <button className="prose-switch" type="button" role="switch" aria-label="Raw source"
          aria-checked={raw} onClick={() => setRaw(value => !value)}>
          <span>{raw ? 'Raw' : 'Preview'}</span>
        </button>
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
