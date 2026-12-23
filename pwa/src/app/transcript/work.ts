// Folds an agent's finished steps into one "Worked for 39s" line, by the desktop's rules
// (crates/omp-deck-gpui/src/live/work.rs, transcript/cards.rs `Entry::part`): thoughts and tool
// calls up to the next words of the agent or the user are one run, which is done once those words
// are there. A run still at the end stays open.

import type { AssistantContent } from '../../vendor/omp-collab/wire.ts';
import { isRecord } from '../../vendor/omp-collab/tool-render/util.ts';
import { type TranscriptEntry, outReply } from './adapter.ts';

export interface WorkRun {
  /** Stable while the transcript grows: the first step's entry and block. */
  key: string;
  done: boolean;
  tools: number;
  failed: number;
  /** Lines changed; null when an edit does not say. */
  edits: { added: number; removed: number } | null;
  /** From the words before the run to the reply after it; null when either is not known. */
  ms: number | null;
  /** The run's first tool call, which names a run of one. */
  name: string;
}

/** The part of a run inside one entry: blocks `from` up to `to`, or the whole entry (0 to 1). */
export interface WorkPart {
  run: WorkRun;
  from: number;
  to: number;
  /** The run starts here, so its line goes here. */
  starts: boolean;
}

export interface Work {
  runs: readonly WorkRun[];
  /** Per entry index; undefined where nothing is work. */
  parts: readonly (readonly WorkPart[] | undefined)[];
}

type Step = { tool: boolean; failed: boolean; edits: WorkRun['edits']; name: string };
type Part = { step: Step } | { at: number | null; reply: boolean } | 'carried';

const NO_EDITS = { added: 0, removed: 0 };
const BREAK: Part = { at: null, reply: false };
/** Tools whose result carries a diff of what they changed. */
const EDITS = new Set(['edit', 'ast_edit', 'patch', 'apply_patch', 'multiedit']);
/** Notices about work in the background; the others are for the reader. */
const CARRIED = new Set(['async-result', 'async-notify', 'launch-completion', 'lsp-late-diagnostic', 'fleet-receipt', 'fleet-sent']);

function edits(name: string, details: unknown, failed: boolean): WorkRun['edits'] {
  if (!EDITS.has(name)) return NO_EDITS;
  const diff = isRecord(details) ? details['diff'] : undefined;
  if (typeof diff !== 'string') return failed ? NO_EDITS : null;
  let added = 0;
  let removed = 0;
  for (const line of diff.split('\n')) {
    if (line.startsWith('+')) added++;
    else if (line.startsWith('-')) removed++;
  }
  return { added, removed };
}

function blockPart(entry: Extract<TranscriptEntry, { kind: 'assistant' }>, block: AssistantContent, index: number): Part {
  if (block.type === 'text') return { at: entry.times.get(index) ?? null, reply: true };
  if (block.type !== 'toolCall') return { step: { tool: false, failed: false, edits: NO_EDITS, name: '' } };
  const result = entry.results.get(block.id);
  const info = entry.calls.get(block.id);
  // What the agent says to its reader: a question, its final report, a mid-turn reply.
  if (block.name === 'ask' || block.name === 'yield') return BREAK;
  if (info?.complete !== false && outReply(block, result) !== null) return BREAK;
  const failed = result?.isError === true;
  const what = block.intent ?? [block.name, info?.summary].filter(Boolean).join(' · ');
  return { step: { tool: true, failed, edits: edits(block.name, result?.details, failed), name: what } };
}

function entryPart(entry: Exclude<TranscriptEntry, { kind: 'assistant' }>): Part {
  switch (entry.kind) {
    case 'user':
      return { at: entry.message.timestamp > 0 ? entry.message.timestamp : null, reply: false };
    case 'tool_result':
      return { step: { tool: false, failed: false, edits: NO_EDITS, name: '' } };
    case 'irc':
    case 'model_change':
      return 'carried';
    case 'notice':
      return CARRIED.has(entry.noticeKind) ? 'carried' : BREAK;
    default:
      return BREAK;
  }
}

export function findWork(entries: readonly TranscriptEntry[]): Work {
  const runs: WorkRun[] = [];
  const parts: (WorkPart[] | undefined)[] = entries.map(() => undefined);
  /** Where the run being read has got to, and its markers since the last step. */
  let run: WorkRun | null = null;
  let spots: { entry: number; block: number }[] = [];
  let steps = 0;
  let since: number | null = null;

  const close = (until: number | null, done: boolean) => {
    if (run !== null && run.tools > 0) {
      const from = since;
      run.done = done;
      run.ms = from !== null && until !== null && until > from ? until - from : null;
      runs.push(run);
      for (const [index, spot] of spots.slice(0, steps).entries()) {
        const list = (parts[spot.entry] ??= []);
        const last = list.at(-1);
        if (last !== undefined && last.run === run) last.to = spot.block + 1;
        else list.push({ run, from: spot.block, to: spot.block + 1, starts: index === 0 });
      }
    }
    run = null;
    spots = [];
    steps = 0;
  };
  const read = (part: Part, entry: number, block: number) => {
    if (part === 'carried') {
      if (run !== null) spots.push({ entry, block });
    } else if ('step' in part) {
      const { step } = part;
      run ??= { key: `${entries[entry]?.key}:${block}`, done: false, tools: 0, failed: 0, edits: NO_EDITS, ms: null, name: '' };
      spots.push({ entry, block });
      steps = spots.length;
      if (step.tool) {
        if (run.tools === 0) run.name = step.name;
        run.tools++;
      }
      if (step.failed) run.failed++;
      run.edits = run.edits !== null && step.edits !== null
        ? { added: run.edits.added + step.edits.added, removed: run.edits.removed + step.edits.removed }
        : null;
    } else {
      close(part.reply ? part.at : null, true);
      since = part.at;
    }
  };

  entries.forEach((entry, index) => {
    if (entry.kind === 'assistant') entry.message.content.forEach((block, at) => read(blockPart(entry, block, at), index, at));
    else read(entryPart(entry), index, 0);
  });
  close(null, false);
  return { runs, parts };
}

/** "850ms", "39.2s", "4m 05s", "1h 02m", as on the desktop. */
export function workTime(ms: number): string {
  const seconds = ms / 1000;
  const two = (value: number) => String(Math.floor(value)).padStart(2, '0');
  if (ms < 1000) return `${Math.round(ms)}ms`;
  if (seconds < 60) return `${seconds.toFixed(1)}s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m ${two(seconds % 60)}s`;
  return `${Math.floor(seconds / 3600)}h ${two((seconds % 3600) / 60)}m`;
}
