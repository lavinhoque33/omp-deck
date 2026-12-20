import { useEffect, useRef, useState, type ButtonHTMLAttributes, type HTMLAttributes } from 'react';

export function useEntryGesture(open: () => void, actions: () => void, dismiss: (() => void) | null): ButtonHTMLAttributes<HTMLButtonElement> {
  const start = useRef<{ id: number; x: number; y: number; timer: number } | null>(null);
  const blocked = useRef(false);
  function stop() {
    if (start.current) window.clearTimeout(start.current.timer);
    start.current = null;
  }
  useEffect(() => stop, []);
  return {
    onPointerDown(event) {
      if (!event.isPrimary || event.button !== 0) { stop(); return; }
      blocked.current = false;
      event.currentTarget.setPointerCapture(event.pointerId);
      start.current = { id: event.pointerId, x: event.clientX, y: event.clientY, timer: window.setTimeout(() => {
        blocked.current = true;
        stop();
        actions();
      }, 520) };
    },
    onPointerMove(event) {
      const from = start.current;
      if (!from || from.id !== event.pointerId) return;
      const dx = from.x - event.clientX;
      const dy = Math.abs(event.clientY - from.y);
      if (Math.abs(dx) + dy > 12) {
        blocked.current = true;
        window.clearTimeout(from.timer);
      }
      if (dismiss) event.currentTarget.parentElement!.style.transform = `translateX(-${dx > dy * 1.5 ? Math.min(98, dx) : 0}px)`;
    },
    onPointerCancel(event) {
      stop();
      blocked.current = true;
      event.currentTarget.parentElement!.style.transform = '';
    },
    onPointerUp(event) {
      const from = start.current;
      event.currentTarget.parentElement!.style.transform = '';
      if (!from || event.pointerId !== from.id) return;
      stop();
      const dx = from.x - event.clientX;
      const dy = Math.abs(event.clientY - from.y);
      if (Math.abs(dx) + dy > 12) blocked.current = true;
      if (dx > 78 && dx > dy * 1.5) dismiss?.();
    },
    onTouchEnd(event) {
      // A synthesized tap after a hold can land on the newly mounted backdrop or action.
      if (blocked.current && event.cancelable) event.preventDefault();
    },
    onContextMenu(event) {
      event.preventDefault();
      if (blocked.current) return;
      stop();
      blocked.current = true;
      actions();
    },
    onClick(event) { if (!blocked.current || event.detail === 0) open(); },
  };
}

// Keep native vertical scrolling. Only a downward drag that began at the top can refresh.
export function usePullRefresh(enabled: boolean, refresh: () => void) {
  const start = useRef<{ x: number; y: number } | null>(null);
  const [label, setLabel] = useState('');
  function reset() { start.current = null; setLabel(''); }
  const events: HTMLAttributes<HTMLDivElement> = {
    onTouchStart(event) {
      const point = event.touches[0];
      if (!enabled || event.currentTarget.scrollTop > 0 || event.touches.length !== 1 || !point) return reset();
      start.current = { x: point.clientX, y: point.clientY };
    },
    onTouchMove(event) {
      const from = start.current;
      const point = event.touches[0];
      if (!from || !point) return;
      const distance = point.clientY - from.y;
      if (distance < -8 || Math.abs(point.clientX - from.x) > 36 || event.currentTarget.scrollTop > 0) return reset();
      setLabel(distance > 85 ? 'Release to refresh' : distance > 16 ? 'Pull to refresh' : '');
    },
    onTouchCancel: reset,
    onTouchEnd(event) {
      const from = start.current;
      const point = event.changedTouches[0];
      reset();
      if (enabled && from && point && point.clientY - from.y > 85 && Math.abs(point.clientX - from.x) <= 36) refresh();
    },
  };
  return { events, label };
}
