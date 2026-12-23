import { describe, expect, test } from 'bun:test';
import { adaptTranscript } from '../src/app/transcript/adapter.ts';
import { findWork, workTime } from '../src/app/transcript/work.ts';
import type { api } from '../src/remote/index.ts';

const user = (at: number | null = 1000): api.Item => ({ type: 'user', text: 'go', from_agent: false, at_unix_ms: at });
const says = (at: number, text = 'Done.'): api.Item => ({ type: 'assistant', text, model: null, at_unix_ms: at });
const thought: api.Item = { type: 'thinking', text: 'hmm' };
const step = (id: string, name = 'bash', extra: { args?: api.JsonValue; details?: api.JsonValue; error?: boolean; images?: api.ImageRef[] } = {}): api.Item[] => [
  { type: 'tool_call', call_id: id, name, intent: null, summary: `run ${id}`, args: '{}', args_value: extra.args ?? {} },
  { type: 'tool_result', call_id: id, name, text: 'ok', is_error: extra.error ?? false, truncated: false, details: extra.details ?? null, images: extra.images ?? [] },
];
const work = (...items: api.Item[]) => findWork(adaptTranscript(items, 0));

describe('findWork', () => {
  test('is done and timed once the answer is there, and stays open at the end', () => {
    const running = work(user(1000), thought, ...step('a'), ...step('b'));
    expect(running.runs.map(run => [run.done, run.tools, run.ms])).toEqual([[false, 2, null]]);
    const done = work(user(1000), thought, ...step('a'), ...step('b'), says(40_200));
    expect(done.runs).toEqual([{ key: '1:0', done: true, tools: 2, failed: 0, edits: { added: 0, removed: 0 }, ms: 39_200, name: 'bash · run a' }]);
    expect(done.parts[1]).toMatchObject([{ from: 0, to: 3, starts: true }]);
    // Interrupted: over with the next prompt, without a time.
    expect(work(user(1000), ...step('a'), user(9000)).runs).toMatchObject([{ done: true, ms: null }]);
  });

  test('words in between start a new run, and a lone thought is not work', () => {
    const { runs, parts } = work(user(1000), ...step('a'), says(3000, 'Next.'), thought, ...step('b'), says(8000), thought, says(9000));
    expect(runs.map(run => [run.key, run.ms])).toEqual([['1:0', 2000], ['1:2', 5000]]);
    expect(parts[1]?.map(part => [part.from, part.to])).toEqual([[0, 1], [2, 4]]);
  });

  test('messages between agents travel inside a run; notices for the reader end it', () => {
    const irc: api.Item = { type: 'irc', from: 'Main', agent: null, text: 'hi', note: null };
    const crossed = work(user(), ...step('a'), irc, ...step('b'), irc, says(2000));
    expect(crossed.runs).toHaveLength(1);
    // Up to the last step: a message after it stays in sight.
    expect(crossed.parts.map(parts => parts?.map(part => [part.from, part.to, part.starts])))
      .toEqual([undefined, [[0, 1, true]], [[0, 1, false]], [[0, 1, false]], undefined, undefined]);
    expect(work(user(), ...step('a'), { type: 'notice', kind: 'skill', text: 'x' }, ...step('b'), says(2000)).runs).toHaveLength(2);
  });

  test('questions, reports and mid-turn replies stay in sight', () => {
    for (const asked of [step('q', 'ask'), step('q', 'yield'), step('q', 'write', { args: { path: 'out://reply', content: 'Halfway.' } })]) {
      const { runs, parts } = work(user(), ...step('a'), ...asked, ...step('b'), says(2000));
      expect(runs.map(run => run.tools)).toEqual([1, 1]);
      expect(parts[1]?.map(part => [part.from, part.to])).toEqual([[0, 1], [2, 3]]);
    }
  });

  test('changed lines come from the diffs, and an unknown change leaves the total out', () => {
    const diff = { diff: '+1|new\n-1|old\n 2|same\n+3|more' };
    expect(work(user(), ...step('a', 'edit', { details: diff }), ...step('b', 'bash', { error: true }), says(2000)).runs)
      .toMatchObject([{ edits: { added: 2, removed: 1 }, failed: 1 }]);
    expect(work(user(), ...step('a', 'edit', { details: diff }), ...step('b', 'edit'), says(2000)).runs)
      .toMatchObject([{ edits: null }]);
    expect(work(user(), ...step('a', 'edit', { error: true }), says(2000)).runs)
      .toMatchObject([{ edits: { added: 0, removed: 0 } }]);
  });

  test('times read as on the desktop', () => {
    expect([850, 39_240, 245_000, 3_725_000].map(workTime)).toEqual(['850ms', '39.2s', '4m 05s', '1h 02m']);
  });
});
