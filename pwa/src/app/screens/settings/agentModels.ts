// The model chain of a task agent: omp's comma-joined patterns (`provider/id:level`, `@role` or a
// free pattern), how the phone names them, and what the picker lists.

import type { api } from '../../../remote/index.ts';
import { tokens } from '../../ui/format.ts';
import { buildModelList, matchesWords, searchWords } from '../conversation/modelList.ts';

export const LEVELS: readonly string[] = ['auto', 'off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'persistent'];

/** What patterns are read against: the desktop's models by selector, and its roles (`@smol` → pattern). */
export interface ModelIndex {
  /** False until the phone has a model list: nothing can be called unknown yet. */
  loaded: boolean;
  models: ReadonlyMap<string, api.Model>;
  roles: ReadonlyMap<string, string>;
}

/** `roles` as the catalogue sends them: `@smol = provider/id:level`. */
export function modelIndex(models: readonly api.Model[] | null, roles: readonly string[]): ModelIndex {
  return {
    loaded: models !== null,
    models: new Map(models?.map((model) => [model.selector, model])),
    roles: new Map(
      roles.map((role) => {
        const at = role.indexOf(' = ');
        return at === -1 ? [role, ''] : [role.slice(0, at), role.slice(at + 3)];
      }),
    ),
  };
}

export function splitChain(value: string | null): string[] {
  return (value ?? '').split(',').map((pattern) => pattern.trim()).filter((pattern) => pattern.length > 0);
}

/** The model and its effort suffix. A listed model whose own id ends like a level (`router:high`) has none. */
export function splitLevel(pattern: string, index: ModelIndex): { base: string; level: string | null } {
  const at = pattern.lastIndexOf(':');
  const level = pattern.slice(at + 1);
  return at <= 0 || index.models.has(pattern) || !LEVELS.includes(level)
    ? { base: pattern, level: null }
    : { base: pattern.slice(0, at), level };
}

export function withLevel(base: string, level: string | null): string {
  return level === null ? base : `${base}:${level}`;
}

/** The pattern a role stands for, null when `base` is no role or the role has no model. */
function roleTarget(base: string, index: ModelIndex): string | null {
  const role = base.startsWith('pi/') ? `@${base.slice(3)}` : base;
  return role.startsWith('@') ? (index.roles.get(role) || null) : null;
}

export interface PatternView {
  base: string;
  /** The entry's own effort suffix. */
  level: string | null;
  /** The effort without a suffix: the agent's own, else the role's. */
  inherited: string | null;
  title: string;
  detail: string;
  /** The efforts to offer; empty when the model has none. */
  levels: readonly string[];
}

export function describePattern(pattern: string, agentLevel: string | null, index: ModelIndex): PatternView {
  const { base, level } = splitLevel(pattern, index);
  const role = roleTarget(base, index);
  const target = role === null ? { base, level: null } : splitLevel(role, index);
  const model = index.models.get(target.base);
  const isRole = base.startsWith('@') || base.startsWith('pi/');
  const supported =
    model === undefined
      ? LEVELS
      : model.thinking.length === 0
        ? []
        : ['auto', 'off', ...model.thinking.filter((entry) => entry !== 'auto' && entry !== 'off')];
  return {
    base,
    level,
    inherited: agentLevel ?? target.level,
    title: isRole ? base : (model?.name ?? base),
    detail: isRole
      ? role === null
        ? 'Model role without a model of its own'
        : `Role · ${model?.name ?? target.base}`
      : model !== undefined
        ? base
        : index.loaded
          ? 'Not in this desktop’s model list'
          : '',
    levels: level === null || supported.includes(level) ? supported : [level, ...supported],
  };
}

/** `Claude Opus 4.5 · high`, with the number of fallbacks behind it. */
export function chainSummary(chain: readonly string[], agentLevel: string | null, index: ModelIndex): string {
  const first = chain[0];
  if (first === undefined) return agentLevel === null ? 'Session model' : `Session model · ${agentLevel}`;
  const view = describePattern(first, agentLevel, index);
  const level = view.level ?? view.inherited;
  const more = chain.length - 1;
  return [view.title, level, more > 0 ? `+${more} ${more === 1 ? 'fallback' : 'fallbacks'}` : null]
    .filter((part) => part !== null)
    .join(' · ');
}

/** `chain` with `base` at `at` (one past the end appends). The effort stays when the new model has it. */
export function pickInto(chain: readonly string[], at: number, base: string, index: ModelIndex): string[] {
  const old = chain[at];
  const level = old === undefined ? null : splitLevel(old, index).level;
  const keep = level !== null && describePattern(base, null, index).levels.includes(level);
  const next = withLevel(base, keep ? level : null);
  return old === undefined ? [...chain, next] : chain.with(at, next);
}

export interface PickerRow {
  value: string;
  title: string;
  detail: string;
  available: boolean;
}

export interface PickerSection {
  key: string;
  title: string;
  rows: PickerRow[];
}

const joined = (...parts: (string | null)[]): string => parts.filter((part) => part !== null).join(' · ');

function modelRow(model: api.Model, id: string | null): PickerRow {
  const context = model.context_window === null ? null : `${tokens(model.context_window)} context`;
  return { value: model.selector, title: model.name, detail: joined(id, context), available: true };
}

/** Roles, favorites, then every provider in the desktop's order; an `@` search lists roles only, as there. */
export function pickerSections(
  models: readonly api.Model[],
  favorites: readonly string[],
  index: ModelIndex,
  query: string,
): PickerSection[] {
  const words = searchWords(query);
  const roles: PickerRow[] = [];
  for (const [role, pattern] of index.roles) {
    if (!matchesWords(words, `${role} ${pattern}`)) continue;
    const target = splitLevel(pattern, index);
    const name = index.models.get(target.base)?.name ?? target.base;
    roles.push({ value: role, title: role, detail: joined(name, target.level), available: true });
  }
  const sections: PickerSection[] = [{ key: 'roles', title: 'Model roles', rows: roles }];
  if (!query.trimStart().startsWith('@')) {
    const view = buildModelList(models, favorites, null, query);
    sections.push({
      key: 'favorites',
      title: 'Favorites',
      rows: view.favorites.map(({ selector, model }) =>
        model === null
          ? { value: selector, title: selector, detail: 'Not available now', available: false }
          : modelRow(model, selector),
      ),
    });
    for (const group of view.groups) {
      sections.push({
        key: `provider:${group.provider}`,
        title: group.provider,
        rows: group.models.map((model) => modelRow(model, model.id === model.name ? null : model.id)),
      });
    }
  }
  return sections.filter((section) => section.rows.length > 0);
}

/** The search text as a pattern of its own, null when it cannot be one or is already listed. */
export function customPattern(query: string, index: ModelIndex): string | null {
  const text = query.trim();
  if (text.length === 0 || text.startsWith(':') || /[,\r\n]/.test(text)) return null;
  return index.models.has(text) || index.roles.has(text) ? null : text;
}

export interface OpenAgent {
  dir: api.AgentDirectory;
  agent: api.AgentDefinition;
}

export const dirKey = (dir: api.AgentDirectory): string => `${dir.scope}:${dir.display}`;

/**
 * The agent an open editor shows, in a newer listing: ids belong to one listing, so it is found by
 * folder and name. Null when it is gone (or no longer the only one of that name).
 */
export function followAgent(open: OpenAgent, dirs: readonly api.AgentDirectory[]): OpenAgent | null {
  const dir = dirs.find((entry) => dirKey(entry) === dirKey(open.dir));
  const found = dir?.agents.filter((agent) => agent.name === open.agent.name) ?? [];
  const agent = found[0];
  return dir === undefined || agent === undefined || found.length > 1 ? null : { dir, agent };
}
