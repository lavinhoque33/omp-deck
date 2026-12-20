import { useEffect, useLayoutEffect, useMemo, useState } from 'react';
import type { api } from '../../../remote/index.ts';
import { type Client, hasS4, hasSessionIndex } from '../../client.ts';
import type { Preferences } from '../../preferences.ts';
import { useClient, useClientState, useFeed } from '../../ui/hooks.ts';
import { type RunningOrder, type RunningRow, entryTitle, runningRows } from './logic.ts';

// Screens remount when switching tabs. Keep only the last displayed ranks for this
// desktop connection, not session payloads or a permanent history of closed sessions.
const orders = new WeakMap<Client, { epoch: string; ranks: RunningOrder }>();

export function useRunningRows(live: readonly api.LiveSession[] | undefined, enabled = true) {
  const client = useClient();
  const welcome = useClientState(state => state.welcome);
  const running = useFeed(enabled && hasS4(welcome) ? { feed: 'running' } : null, 'running');
  const epoch = welcome?.epoch;
  const rows = useMemo(() => {
    if (!enabled || !live) return [];
    const last = orders.get(client);
    return runningRows(live, running?.sessions ?? [], last && last.epoch === epoch ? last.ranks : undefined);
  }, [client, enabled, live, running, epoch]);
  useLayoutEffect(() => {
    // Do not freeze provisional feed order before the first recency snapshot arrives.
    if (!enabled || !live || !welcome || (hasS4(welcome) && !running)) return;
    const ranks = new Map(rows.map(({ key, active }, index) => [key, { active, index }]));
    orders.set(client, { epoch: welcome.epoch, ranks });
  }, [client, enabled, live, welcome, running, rows]);
  return { rows, running };
}

type Page = Extract<api.FeedValue, { feed: 'session_index' }>;
export type Entry = Pick<api.SessionIndexEntry, 'project' | 'display' | 'session' | 'model'>;

// Keep the head subscribed for invalidation and only one continuation in flight. A rescan
// replaces a complete directory atomically: never stitch offsets from different revisions.
export function useSessionIndex() {
  const enabled = useClientState(state => hasSessionIndex(state.welcome));
  const head = useFeed(enabled ? { feed: 'session_index', offset: 0 } : null, 'session_index');
  const [batch, setBatch] = useState<{ head: Page; pages: Page[]; offset: number }>();
  const [complete, setComplete] = useState<Page[]>();
  const offset = batch?.head === head ? batch?.offset : head?.entries.length;
  const next = useFeed(head && offset && offset < head.total ? { feed: 'session_index', offset } : null, 'session_index');
  useEffect(() => {
    if (!head) {
      setBatch(undefined);
      setComplete(undefined);
      return;
    }
    if (head.entries.length === head.total) {
      setComplete([head]);
      setBatch(undefined);
      return;
    }
    if (!next || next.revision !== head.revision || next.offset !== offset || !next.entries.length) return;
    const pages = batch?.head === head ? [...batch.pages, next] : [head, next];
    const end = next.offset + next.entries.length;
    setBatch({ head, pages, offset: end });
    if (end === head.total) setComplete(pages);
  }, [head, next, offset, batch]);
  const index = useMemo(() => {
    if (!complete) return undefined;
    const entries: api.SessionIndexEntry[] = [];
    const byProject = new Map<string, api.SessionIndexEntry[]>();
    for (const page of complete) for (const entry of page.entries) {
      entries.push(entry);
      const list = byProject.get(entry.project);
      if (list) list.push(entry);
      else byProject.set(entry.project, [entry]);
    }
    return { entries, byProject };
  }, [complete]);
  return { enabled, index: enabled ? index : undefined };
}

export function sessionOrder(order: Preferences['order'], running: ReadonlyMap<string, number>, project: boolean) {
  return (a: api.SessionSummary, b: api.SessionSummary) => {
    if (order === 'Title') return entryTitle(a).localeCompare(entryTitle(b));
    if (order === 'Oldest first') return a.modified_unix_ms - b.modified_unix_ms;
    return (project ? Number(!!b.bookmarked) - Number(!!a.bookmarked) : 0)
      || (running.get(a.id) ?? Infinity) - (running.get(b.id) ?? Infinity)
      || b.modified_unix_ms - a.modified_unix_ms || a.id.localeCompare(b.id);
  };
}

export function runningIndex(rows: readonly RunningRow[]) {
  const rank = new Map<string, number>();
  const live = new Map<string, api.LiveSession>();
  const detached = new Map<string, api.Activity>();
  for (const [i, row] of rows.entries()) {
    if (!row.session) continue;
    if (!rank.has(row.session)) rank.set(row.session, i);
    if (row.live) live.set(row.session, row.live);
    else detached.set(row.session, row.activity ?? 'unknown');
  }
  return { rank, live, detached };
}

export function matches(entry: Entry, needle: string, live: ReadonlyMap<string, api.LiveSession>): boolean {
  const { session } = entry;
  return !needle || [session.title, session.first_prompt, session.id, entry.display, entry.model, live.get(session.id)?.model]
    .some(value => value?.toLowerCase().includes(needle));
}
