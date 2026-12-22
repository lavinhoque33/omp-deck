import { createContext, useContext, useMemo, type ReactNode } from 'react';
import type { api } from '../../remote/index.ts';
import { shortModel } from '../ui/format.ts';
import { useFeed } from '../ui/hooks.ts';
import { useS4 } from '../ui/kit.tsx';

const Directory = createContext<{ parent: string | null; agents: ReadonlyMap<string, api.AgentView> }>({ parent: null, agents: new Map() });

/** One shared subscription per conversation, never one per tool row. */
export function AgentDirectory({ session, parent, children }: { session: string | null; parent: string | null; children: ReactNode }): ReactNode {
  const supported = useS4();
  const feed = useFeed(supported && session !== null ? { feed: 'agents', session } : null, 'agents');
  const value = useMemo(() => {
    const agents = new Map<string, api.AgentView>();
    if (feed) for (const agent of feed.agents) agents.set(agent.id, agent);
    return { parent, agents };
  }, [parent, feed]);
  return <Directory value={value}>{children}</Directory>;
}

/** A task inside a child transcript can name its own child without the parent prefix. */
export function useAgent(id: string | null): api.AgentView | undefined {
  const { agents, parent } = useContext(Directory);
  if (!id) return undefined;
  return (parent && id !== parent && !id.includes('.') ? agents.get(`${parent}.${id}`) : undefined) ?? agents.get(id);
}

export function AgentFacts({ id, model, thinking }: { id: string | null; model?: string | null; thinking?: string | null }): ReactNode {
  const agent = useAgent(id);
  const raw = model?.trim() || agent?.model?.trim();
  const suffix = raw?.match(/:(off|minimal|low|medium|high|xhigh|max|persistent|auto)$/);
  const selector = suffix ? raw?.slice(0, suffix.index) : raw;
  const sameModel = !model || selector === agent?.model || selector === (agent?.model && shortModel(agent.model));
  const level = thinking?.trim() || suffix?.[1] || (sameModel ? agent?.thinking?.trim() : null);
  if (!selector && !level) return null;
  return (
    <span className="agent-facts">
      {selector && <span className="agent-model" title={selector}>{shortModel(selector)}</span>}
      {level && <span className="agent-effort" aria-label={`Thinking: ${level}`}>{level}</span>}
    </span>
  );
}
