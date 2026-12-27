import { describe, expect, test } from 'bun:test';
import {
  chainSummary, customPattern, describePattern, followAgent, modelIndex, pickerSections, pickInto, splitLevel,
} from '../src/app/screens/settings/agentModels.ts';
import type { api } from '../src/remote/index.ts';

const model = (provider: string, id: string, name: string, thinking: string[] = []): api.Model => ({
  selector: `${provider}/${id}`,
  provider,
  id,
  name,
  context_window: 200_000,
  max_tokens: null,
  reasoning: thinking.length > 0,
  thinking,
  input: ['text'],
  cost_input: null,
  cost_output: null,
});

const MODELS = [
  model('anthropic', 'claude-opus', 'Claude Opus', ['low', 'high', 'max']),
  model('anthropic', 'claude-haiku', 'Claude Haiku'),
  model('nanogpt', 'coding-router', 'Coding Router', ['low', 'high']),
  model('nanogpt', 'coding-router:high', 'Coding Router High', ['low', 'high']),
  model('openai-codex', 'gpt', 'GPT', ['low', 'medium']),
];
const INDEX = modelIndex(MODELS, ['@slow = anthropic/claude-opus:max', '@tiny = anthropic/claude-haiku', '@plan = ']);

describe('agent model patterns', () => {
  test('a listed id that ends like an effort is the model, not its effort', () => {
    expect(splitLevel('nanogpt/coding-router:high', INDEX)).toEqual({ base: 'nanogpt/coding-router:high', level: null });
    expect(splitLevel('nanogpt/coding-router:low', INDEX)).toEqual({ base: 'nanogpt/coding-router', level: 'low' });
    expect(splitLevel('nanogpt/coding-router:high:low', INDEX)).toEqual({ base: 'nanogpt/coding-router:high', level: 'low' });
    expect(splitLevel('nanogpt/other:free', INDEX)).toEqual({ base: 'nanogpt/other:free', level: null });
  });

  test('offers the efforts of the model, of the role’s model, and all for an unknown pattern', () => {
    expect(describePattern('anthropic/claude-opus', null, INDEX).levels).toEqual(['auto', 'off', 'low', 'high', 'max']);
    expect(describePattern('@slow', null, INDEX).levels).toEqual(['auto', 'off', 'low', 'high', 'max']);
    expect(describePattern('anthropic/claude-haiku', null, INDEX).levels).toEqual([]);
    expect(describePattern('gpt-*', null, INDEX).levels).toContain('persistent');
    // An effort the model no longer lists stays visible, so it can be taken away.
    expect(describePattern('anthropic/claude-haiku:high', null, INDEX).levels).toEqual(['high']);
  });

  test('inherits the agent’s effort before the role’s', () => {
    expect(describePattern('@slow', null, INDEX).inherited).toBe('max');
    expect(describePattern('@slow', 'low', INDEX).inherited).toBe('low');
    expect(describePattern('pi/slow', null, INDEX).detail).toBe('Role · Claude Opus');
  });

  test('says a model is not listed only once there is a list', () => {
    expect(describePattern('gone/model', null, INDEX).detail).toContain('Not in');
    expect(describePattern('gone/model', null, modelIndex(null, [])).detail).toBe('');
  });

  test('summarizes a chain', () => {
    expect(chainSummary(['anthropic/claude-opus:high', '@tiny', 'gone/x'], null, INDEX)).toBe('Claude Opus · high · +2 fallbacks');
    expect(chainSummary([], 'low', INDEX)).toBe('Session model · low');
  });

  test('replacing keeps the effort only when the new model has it, and one past the end appends', () => {
    const chain = ['anthropic/claude-opus:high', '@tiny'];
    expect(pickInto(chain, 0, 'nanogpt/coding-router', INDEX)).toEqual(['nanogpt/coding-router:high', '@tiny']);
    expect(pickInto(chain, 0, 'openai-codex/gpt', INDEX)).toEqual(['openai-codex/gpt', '@tiny']);
    expect(pickInto(chain, 2, 'openai-codex/gpt', INDEX)).toEqual([...chain, 'openai-codex/gpt']);
  });
});

describe('agent model picker', () => {
  const titles = (query: string) => pickerSections(MODELS, ['openai-codex/gpt', 'gone/x'], INDEX, query).map((section) => section.title);

  test('lists every provider after roles and favorites, whatever the entry holds now', () => {
    expect(titles('')).toEqual(['Model roles', 'Favorites', 'anthropic', 'nanogpt', 'openai-codex']);
  });

  test('finds a pasted selector, and only roles for @', () => {
    expect(titles('openai-codex/gpt')).toEqual(['Favorites', 'openai-codex']);
    expect(titles('@')).toEqual(['Model roles']);
  });

  test('offers free text unless it is listed or cannot be one pattern', () => {
    expect(customPattern(' claude-* ', INDEX)).toBe('claude-*');
    for (const text of ['', 'a, b', ':high', '@slow', 'openai-codex/gpt']) expect(customPattern(text, INDEX)).toBeNull();
  });
});

describe('an open editor in a newer listing', () => {
  const agent = (id: string, name: string): api.AgentDefinition => ({
    id, name, description: '', model: null, thinking: null, prompt: '', issue: null, disabled: false, model_override: null,
  });
  const dir = (id: string, agents: api.AgentDefinition[]): api.AgentDirectory => ({ id, scope: 'User', display: 'Personal', error: null, agents });
  const open = { dir: dir('f-1', []), agent: agent('f-2', 'scout') };

  test('takes the new ids', () => {
    const now = followAgent(open, [dir('f-3', [agent('f-4', 'other'), agent('f-5', 'scout')])]);
    expect([now?.dir.id, now?.agent.id]).toEqual(['f-3', 'f-5']);
  });

  test('is dropped when the agent is gone or ambiguous', () => {
    expect(followAgent(open, [dir('f-3', [])])).toBeNull();
    expect(followAgent(open, [dir('f-3', [agent('f-4', 'scout'), agent('f-5', 'scout')])])).toBeNull();
  });
});
