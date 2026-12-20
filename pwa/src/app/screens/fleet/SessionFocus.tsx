import { type ButtonHTMLAttributes, type ReactNode, useLayoutEffect, useRef, useState } from 'react';
import { useNav } from '../../nav.ts';
import { shortModel, statusLabel } from '../../ui/format.ts';
import { progressSummary } from '../../ui/progress-model.ts';
import type { RunningRow } from './logic.ts';

export interface SessionPosition {
  key: string;
  index: number;
}

type FocusState = Pick<RunningRow, 'live'> & Partial<Pick<RunningRow, 'activity'>>;
export function needsAttention(row: FocusState): boolean {
  return row.live?.status.state === 'attention' || row.activity === 'attention' ||
    !!row.live?.pending_ui?.length || !!row.live?.requests.some(request => request.delivery.state === 'awaiting_confirm');
}

export function projectLabel(path: string): string {
  return path.split(/[\\/]/).pop() || path;
}

export function useSessionPager<T extends { key: string }>(
  rows: readonly T[],
  position: { current: SessionPosition | null },
  onOpen: (row: T) => void,
  ranked: boolean,
) {
  const [cursor, setCursor] = useState(() => position.current);
  const found = cursor === null ? -1 : rows.findIndex(row => row.key === cursor.key);
  const index = found >= 0 ? found : Math.min(cursor?.index ?? 0, rows.length - 1);
  const row = rows[index];
  const content = useRef<HTMLSpanElement>(null);
  const gesture = useRef<{ id: number; x: number; y: number; key: string } | null>(null);
  const swiped = useRef(false);
  const direction = useRef(0);

  // Feed order follows activity, not the user's position. Only fall back to an index on exit.
  useLayoutEffect(() => {
    // Live often arrives before backend recency. Don't pin a provisional first card
    // or forget a detached selection while the roster is still incomplete.
    if (!ranked && found < 0) return;
    if (row === undefined) {
      position.current = null;
      if (cursor !== null) setCursor(null);
      return;
    }
    if (cursor?.key !== row.key || cursor.index !== index) {
      const next = { key: row.key, index };
      position.current = next;
      setCursor(next);
    }
    const motion = document.documentElement.dataset['motion'];
    if (direction.current !== 0 && motion !== 'On' && (motion === 'Off' || !matchMedia('(prefers-reduced-motion: reduce)').matches)) {
      content.current?.animate([{ transform: `translateX(${direction.current * 100}%)` }, { transform: 'translateX(0)' }],
        { duration: 210, easing: 'cubic-bezier(.2,.7,.3,1)' });
    }
    direction.current = 0;
  }, [cursor, row?.key, index, position, ranked, found]);

  const select = (target: number, step = 0) => {
    const next = rows[target];
    if (!next) return;
    direction.current = step;
    position.current = { key: next.key, index: target };
    setCursor(position.current);
  };
  const move = (step: number) => select(index + step, step);
  const dots = Math.min(5, rows.length);
  const start = Math.max(0, Math.min(index - 2, rows.length - dots));
  const gestures: ButtonHTMLAttributes<HTMLButtonElement> = {
    onPointerDown(event) {
      if (!event.isPrimary || event.button !== 0) return;
      swiped.current = false;
      gesture.current = { id: event.pointerId, x: event.clientX, y: event.clientY, key: row.key };
      event.currentTarget.setPointerCapture(event.pointerId);
    },
    onPointerCancel() { gesture.current = null; },
    onPointerUp(event) {
      const from = gesture.current;
      if (!from || from.id !== event.pointerId) return;
      gesture.current = null;
      const dx = event.clientX - from.x;
      const dy = event.clientY - from.y;
      swiped.current = Math.hypot(dx, dy) > 12 || from.key !== row.key;
      if (from.key === row.key && Math.abs(dx) >= 36 && Math.abs(dx) > Math.abs(dy) * 1.4) move(dx < 0 ? 1 : -1);
    },
    onClick(event) { if (event.detail === 0 || !swiped.current) onOpen(row); },
    onKeyDown(event) {
      if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
      event.preventDefault();
      move(event.key === 'ArrowLeft' ? -1 : 1);
    },
  };
  const pager = rows.length > 1 && (
    <div className="focus-pager">
      <span aria-live="polite" aria-atomic="true">{index + 1} / {rows.length}</span>
      <span className="focus-dots" aria-hidden="true">
        {Array.from({ length: dots }, (_, i) => <i key={i} className={start + i === index ? 'current' : undefined} />)}
      </span>
      <div>
        <button type="button" aria-label="Previous running session" disabled={index === 0} onClick={() => move(-1)}>‹</button>
        <button type="button" aria-label="Next running session" disabled={index === rows.length - 1} onClick={() => move(1)}>›</button>
      </div>
    </div>
  );
  return { row, content, gestures, pager, select };
}

export function sessionSignal({ live, activity }: FocusState) {
  const attention = needsAttention({ live, activity });
  const exited = live?.status.state === 'exited';
  const working = !attention && !exited && (live?.busy || live?.status.state === 'busy' || activity === 'busy');
  const label = attention ? 'Needs input' : working ? 'Working' : live ? statusLabel(live) : 'Running';
  const light = <span className="focus-light" aria-hidden="true">
    {attention ? <span className="focus-alert">!</span> :
      working ? <span className="busy" /> : <span className={exited ? 'dot off' : 'dot'} />}
  </span>;
  return { label, light };
}

export function FocusStatus(state: FocusState) {
  const { label, light } = sessionSignal(state);
  return <span className="focus-status">{light}{label}</span>;
}

export function RunningCard({ rows, position, onOpen, onActions, ranked }: {
  ranked: boolean;
  rows: readonly RunningRow[];
  position: { current: SessionPosition | null };
  onOpen: (row: RunningRow) => void;
  onActions: (row: RunningRow) => void;
}): ReactNode {
  const nav = useNav();
  const { row, content, gestures, pager } = useSessionPager(rows, position, onOpen, ranked);
  if (!row) return null;
  const live = row.live;
  const attention = needsAttention(row);
  const progress = live?.progress ? progressSummary(live.progress) : null;
  return (
    <section className="focus-deck" aria-label="Running sessions" aria-roledescription="carousel">
      <div className={`focus-card${attention ? ' needs-input' : ''}`}>
        <button type="button" className="focus-open" {...gestures}>
          <span className="focus-content" ref={content}>
          <FocusStatus live={live} activity={row.activity} />
          <strong>{row.title}</strong>
          <span className="focus-meta" title={row.display}>{projectLabel(row.display)}{live?.model && ` · ${shortModel(live.model)}`}</span>
          <span className="focus-bottom">
            {progress && progress.total > 0 ? <>
              <span className="focus-track" aria-hidden="true" style={{ maskSize: `${100 / Math.min(progress.total, 16)}% 100%` }}>
                <span style={{ width: `${100 * progress.completed / progress.total}%` }} />
              </span>
              {progress.completed} of {progress.total} tasks
            </> : <span>Open session</span>}
            <svg width="19" height="19" viewBox="0 0 24 24" stroke="currentColor" fill="none" strokeWidth="1.8" aria-hidden="true"><path d="M3 12h17m-7-7 7 7-7 7" /></svg>
          </span>
          </span>
        </button>
        <button className="focus-menu" type="button" aria-label={`Actions for ${row.title}`}
          onClick={() => row.session === null ? nav.push({ kind: 'running' }) : onActions(row)}>⋯</button>
      </div>
      {pager}
    </section>
  );
}
