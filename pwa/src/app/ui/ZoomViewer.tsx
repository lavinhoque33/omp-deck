// The full-screen viewer of images and drawings: pinch, double tap or the buttons zoom, a finger
// moves the picture, a tap beside it closes. (The page itself cannot be zoomed in the Android app.)

import { type ReactNode, useLayoutEffect, useRef } from 'react';

export interface Size {
  width: number;
  height: number;
}

const DOUBLE_TAP_MS = 300;
/** A finger that moved less than this only tapped. */
const TAP_SLOP = 10;

export function ZoomViewer({ label, note, close, children }: { label: string; note?: string; close: () => void; children: ReactNode }): ReactNode {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);
  return <dialog ref={dialog} className="zoom-viewer" aria-label={label} onClose={event => {
    // A close event queued by cleanup can arrive after a StrictMode remount.
    if (!event.currentTarget.open) close();
  }}>
    <div className="drawing-tools">
      {note && <strong>{note}</strong>}
      <button type="button" aria-label="Zoom out" data-zoom="out">−</button>
      <button type="button" aria-label="Zoom in" data-zoom="in">+</button>
      <button type="button" data-zoom="actual">Actual size</button>
      <button type="button" data-zoom="fit">Fit</button>
      <button type="button" aria-label="Close preview" onClick={() => dialog.current?.close()}>×</button>
    </div>
    {children}
  </dialog>;
}

export function ImageViewer({ src, alt, note, close }: { src: string; alt: string; note: string; close: () => void }): ReactNode {
  const stage = useRef<HTMLDivElement>(null);
  const picture = useRef<HTMLImageElement>(null);
  useLayoutEffect(() => {
    const image = picture.current!;
    return zoomable(stage.current!, image, () => ({ width: image.offsetWidth, height: image.offsetHeight }), true);
  }, [src]);
  return <ZoomViewer label="Image preview" note={note} close={close}>
    <div ref={stage} className="drawing-stage"><img ref={picture} className="zoom-picture" src={src} alt={alt} draggable={false} /></div>
  </ZoomViewer>;
}

/**
 * Shows `surface` whole in `frame`, the stage of a {@link ZoomViewer}, and lets the user zoom and move it.
 * `measure` gives its own size, zero while unknown. `pixels`: its actual size is a pixel per screen pixel.
 */
export function zoomable(frame: HTMLElement, surface: HTMLElement, measure: () => Size, pixels = false): () => void {
  const dialog = frame.closest('dialog')!;
  let width = 0, height = 0, scale = 1, fit = 1, actual = 1, x = 0, y = 0;
  /** It stays whole, also when the phone is turned, until the user zooms. */
  let whole = true;
  /** Where an event is in the frame. The app's own scale (CSS `zoom`) counts in the page's pixels only. */
  const local = (clientX: number, clientY: number) => {
    const rect = frame.getBoundingClientRect();
    const unit = frame.clientWidth / rect.width;
    return { x: (clientX - rect.left) * unit, y: (clientY - rect.top) * unit };
  };
  const clamp = (p: number, size: number, space: number) => size <= space ? (space - size) / 2 : Math.max(space - size, Math.min(0, p));
  const pointers = new Map<number, PointerEvent>();
  function paint() {
    const left = clamp(x, width * scale, frame.clientWidth), top = clamp(y, height * scale, frame.clientHeight);
    surface.style.transform = `translate(${left}px,${top}px) scale(${scale})`;
    // A pinch remembers where it holds the picture, for when the edges allow it to be there again.
    if (pointers.size < 2) { x = left; y = top; }
  }
  function layout() {
    if (!frame.clientWidth) return;
    ({ width, height } = measure());
    if (!width || !height) return;
    fit = Math.min(frame.clientWidth / width, frame.clientHeight / height);
    if (pixels) actual = frame.clientWidth / (frame.getBoundingClientRect().width * devicePixelRatio);
    if (whole) scale = fit;
    paint();
  }
  function reset() {
    whole = true;
    layout();
  }
  /** Zooms to `next` around a point of the frame, which moves by `dx`, `dy`. */
  function zoom(next: number, cx: number, cy: number, dx = 0, dy = 0) {
    const target = Math.max(Math.min(actual, fit), Math.min(Math.max(8 * actual, fit * 4), next));
    x = cx + dx - (cx - x) * target / scale;
    y = cy + dy - (cy - y) * target / scale;
    scale = target;
    whole = Math.abs(scale / fit - 1) < 0.01;
    paint();
  }

  const events = new AbortController();
  const options = { signal: events.signal };
  // The stage handles all movement. Suppress Chromium's synthetic fling,
  // which otherwise consumes the next toolbar tap after a quick drag.
  frame.addEventListener('touchmove', event => event.preventDefault(), { ...options, passive: false });
  let start = { x: 0, y: 0 }, moved = false;
  let tap = { at: -Infinity, x: 0, y: 0 };
  function gesture() {
    const [a, b = a] = pointers.values();
    return { ...local((a!.clientX + b!.clientX) / 2, (a!.clientY + b!.clientY) / 2),
      distance: Math.hypot(a!.clientX - b!.clientX, a!.clientY - b!.clientY) };
  }
  frame.addEventListener('pointerdown', event => {
    if (pointers.size >= 2) return;
    moved = pointers.size > 0;
    start = { x: event.clientX, y: event.clientY };
    frame.setPointerCapture(event.pointerId);
    pointers.set(event.pointerId, event);
  }, options);
  frame.addEventListener('pointermove', event => {
    if (!pointers.has(event.pointerId)) return;
    moved ||= Math.hypot(event.clientX - start.x, event.clientY - start.y) > TAP_SLOP;
    const before = gesture();
    pointers.set(event.pointerId, event);
    const after = gesture();
    zoom(before.distance ? scale * after.distance / before.distance : scale, before.x, before.y, after.x - before.x, after.y - before.y);
  }, options);
  frame.addEventListener('lostpointercapture', event => {
    pointers.delete(event.pointerId);
    paint();
  }, options);
  dialog.addEventListener('click', event => {
    const action = event.target instanceof HTMLElement && event.target.dataset['zoom'];
    if (action === 'fit') reset();
    else if (action) zoom(action === 'actual' ? actual : scale * (action === 'in' ? 1.5 : 1 / 1.5), frame.clientWidth / 2, frame.clientHeight / 2);
  }, options);
  // A click, not the finger's release: closing on that would click what is behind the viewer.
  frame.addEventListener('click', event => {
    if (moved) return;
    const at = local(event.clientX, event.clientY);
    if (at.x < x || at.x > x + width * scale || at.y < y || at.y > y + height * scale) return dialog.close();
    const again = event.timeStamp - tap.at < DOUBLE_TAP_MS && Math.hypot(event.clientX - tap.x, event.clientY - tap.y) < 4 * TAP_SLOP;
    tap = { at: again ? -Infinity : event.timeStamp, x: event.clientX, y: event.clientY };
    if (!again) return;
    if (whole) zoom(Math.max(fit * 2.5, actual), at.x, at.y);
    else reset();
  }, options);

  const observer = new ResizeObserver(layout);
  observer.observe(frame);
  observer.observe(surface);
  layout();
  return () => { observer.disconnect(); events.abort(); };
}
