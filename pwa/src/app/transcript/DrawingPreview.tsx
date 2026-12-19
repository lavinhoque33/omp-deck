import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import { parseDrawing, type Drawing } from './drawing.ts';
import { restoreReplySource, type ReplySlots } from './reply-slots.ts';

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
    {large && drawing && <Viewer drawing={drawing} close={() => setLarge(false)} />}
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
    const gestures = viewport(frame, surface, full, drawing);
    const observer = new ResizeObserver(gestures.fit);
    observer.observe(frame);
    observer.observe(surface);
    gestures.fit();
    return () => { observer.disconnect(); gestures.stop(); };
  }, [drawing, full]);
  return <div ref={stage} className="drawing-stage"><div className="drawing-surface" ref={host} inert /></div>;
}

function Viewer({ drawing, close }: { drawing: Drawing; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);
  return <dialog ref={dialog} className="drawing-viewer" aria-label="Drawing preview" onClose={event => {
    // A close event queued by cleanup can arrive after a StrictMode remount.
    if (!event.currentTarget.open) close();
  }}>
    <div className="drawing-tools">
      <button type="button" aria-label="Zoom out" data-zoom="out">−</button>
      <button type="button" aria-label="Zoom in" data-zoom="in">+</button>
      <button type="button" data-zoom="actual">Actual size</button>
      <button type="button" data-zoom="fit">Fit</button>
      <button type="button" aria-label="Close preview" onClick={close}>×</button>
    </div>
    <Canvas drawing={drawing} full />
  </dialog>;
}

function viewport(frame: HTMLElement, surface: HTMLElement, full: boolean, drawing: Drawing) {
  let width = 0, height = 0, scale = 1, fitScale = 1, x = 0, y = 0;
  const clamp = (p: number, size: number, space: number) => size <= space ? (space - size) / 2 : Math.max(space - size, Math.min(0, p));
  function paint() {
    x = clamp(x, width * scale, frame.clientWidth);
    y = clamp(y, height * scale, frame.clientHeight);
    surface.style.transform = `translate(${x}px,${y}px) scale(${scale})`;
  }
  function fit() {
    if (!frame.clientWidth) return;
    surface.style.width = `${drawing.width ?? Math.min(800, frame.clientWidth)}px`;
    width = Math.max(surface.offsetWidth, surface.scrollWidth);
    height = Math.max(1, surface.scrollHeight);
    fitScale = Math.min(frame.clientWidth / width, full ? frame.clientHeight / height : 1);
    if (!full) {
      fitScale = Math.min(fitScale, 560 / height);
      frame.style.height = `${Math.ceil(height * fitScale)}px`;
    }
    scale = fitScale;
    paint();
  }
  const events = new AbortController();
  if (full) {
    const options = { signal: events.signal };
    // The stage handles all movement. Suppress Chromium's synthetic fling,
    // which otherwise consumes the next toolbar tap after a quick drag.
    frame.addEventListener('touchmove', event => event.preventDefault(), { ...options, passive: false });
    const pointers = new Map<number, PointerEvent>();
    function gesture() {
      const [a, b = a] = pointers.values();
      const rect = frame.getBoundingClientRect();
      return { x: (a.clientX + b.clientX) / 2 - rect.left, y: (a.clientY + b.clientY) / 2 - rect.top,
        distance: Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY) };
    }
    function zoom(next: number, cx: number, cy: number, dx = 0, dy = 0) {
      const target = Math.max(Math.min(1, fitScale), Math.min(Math.max(8, fitScale * 4), next));
      x = cx + dx - (cx - x) * target / scale;
      y = cy + dy - (cy - y) * target / scale;
      scale = target;
      paint();
    }
    frame.addEventListener('pointerdown', event => {
      if (pointers.size >= 2) return;
      frame.setPointerCapture(event.pointerId);
      pointers.set(event.pointerId, event);
    }, options);
    frame.addEventListener('pointermove', event => {
      if (!pointers.has(event.pointerId)) return;
      const before = gesture();
      pointers.set(event.pointerId, event);
      const after = gesture();
      zoom(before.distance ? scale * after.distance / before.distance : scale, before.x, before.y, after.x - before.x, after.y - before.y);
    }, options);
    frame.addEventListener('lostpointercapture', event => { pointers.delete(event.pointerId); }, options);
    frame.closest('dialog')!.addEventListener('click', event => {
      const action = event.target instanceof HTMLElement && event.target.dataset['zoom'];
      if (action === 'fit') fit();
      else if (action) zoom(action === 'actual' ? 1 : scale * (action === 'in' ? 1.5 : 1 / 1.5), frame.clientWidth / 2, frame.clientHeight / 2);
    }, options);
  }
  return { fit, stop: () => events.abort() };
}
