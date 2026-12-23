import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import { parseDrawing, type Drawing } from './drawing.ts';
import { restoreReplySource, type ReplySlots } from './reply-slots.ts';
import { type Size, ZoomViewer, zoomable } from '../ui/ZoomViewer.tsx';

export function DrawingPreview({ source, language, replySlots }: { source: string; language: string; replySlots?: ReplySlots }) {
  const original = useMemo(() => replySlots ? restoreReplySource(source, replySlots) : source, [source, replySlots]);
  const result = useMemo(() => {
    try {
      return parseDrawing(source, language === 'svg', replySlots);
    } catch (error) {
      return error instanceof Error ? error.message : 'Cannot preview this drawing.';
    }
  }, [source, language, replySlots]);
  const [showCode, setCode] = useState(false);
  const [large, setLarge] = useState(false);
  const drawing = typeof result === 'string' ? null : result;
  const code = showCode || !drawing;
  return <div className="drawing">
    <div className="drawing-tools">
      <strong>{language.toUpperCase()}</strong>
      <button type="button" aria-pressed={!code} disabled={!drawing} onClick={() => setCode(false)}>Preview</button>
      <button type="button" aria-pressed={code} onClick={() => setCode(true)}>Source</button>
      <SourceCopy source={original} onUnavailable={() => setCode(true)} />
    </div>
    {typeof result === 'string' && <small>{result}</small>}
    {code ? <pre><code>{original}</code></pre> : <button type="button" className="drawing-thumb" aria-label="Enlarge preview" onClick={() => setLarge(true)}>
      <Canvas drawing={drawing} />
    </button>}
    {large && drawing && <ZoomViewer label="Drawing preview" close={() => setLarge(false)}><Canvas drawing={drawing} full /></ZoomViewer>}
    {replySlots && !code && drawing.imageIndices.map(index => <div key={index}>{replySlots.render(index)}</div>)}
  </div>;
}

export function SourceCopy({ source, onUnavailable }: { source: string; onUnavailable: () => void }) {
  const [copy, setCopy] = useState('Copy');
  async function copySource() {
    try {
      await navigator.clipboard.writeText(source);
      setCopy('Copied');
    } catch {
      onUnavailable();
      setCopy('Select text');
    }
  }
  return <button type="button" title="Copy original source" onClick={() => void copySource()}>{copy}</button>;
}

// Only the preview host is in the transcript. Its inert contents cannot focus,
// receive clicks, paint outside the viewport or style surrounding messages.
function Canvas({ drawing, full = false }: { drawing: Drawing; full?: boolean }) {
  const stage = useRef<HTMLDivElement>(null);
  const host = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const frame = stage.current!;
    const surface = host.current!;
    const shadow = surface.shadowRoot ?? surface.attachShadow({ mode: 'open' });
    shadow.adoptedStyleSheets = drawing.sheets;
    shadow.replaceChildren(full ? drawing.content.cloneNode(true) : drawing.content);
    const measure = (): Size => {
      surface.style.width = `${drawing.width ?? Math.min(800, frame.clientWidth)}px`;
      return { width: Math.max(surface.offsetWidth, surface.scrollWidth), height: Math.max(1, surface.scrollHeight) };
    };
    if (full) return zoomable(frame, surface, measure);
    const fit = () => {
      if (!frame.clientWidth) return;
      const { width, height } = measure();
      const scale = Math.min(frame.clientWidth / width, 1, 560 / height);
      frame.style.height = `${Math.ceil(height * scale)}px`;
      surface.style.transform = `translate(${Math.max(0, (frame.clientWidth - width * scale) / 2)}px,0) scale(${scale})`;
    };
    const observer = new ResizeObserver(fit);
    observer.observe(frame);
    observer.observe(surface);
    fit();
    return () => observer.disconnect();
  }, [drawing, full]);
  return <div ref={stage} className="drawing-stage"><div className="drawing-surface" ref={host} inert /></div>;
}
