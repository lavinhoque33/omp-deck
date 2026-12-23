// The numbered options the last reply ends with, as buttons. A pick goes out as a message of its
// own; the text and files in the composer stay.

import { type ReactNode, useMemo, useState } from 'react';
import type { api } from '../../../remote/index.ts';
import { answer, choices } from '../../transcript/choices.ts';
import { perform, succeeded } from '../../ui/format.ts';
import { useCan, useClient } from '../../ui/hooks.ts';
import { useS4 } from '../../ui/kit.tsx';

/** The text the conversation ends with; null when the user spoke last or omp ended with a tool. */
export function closingReply(items: readonly api.Item[]): string | null {
  for (let i = items.length - 1; i >= 0; i--) {
    const item = items[i]!;
    if (item.type === 'assistant') return item.text;
    if (item.type !== 'notice' && item.type !== 'model_change') return null;
  }
  return null;
}

/** Keyed by session and reply: a new reply starts with nothing picked or hidden. */
export function QuickReplies({ live, reply }: { live: api.LiveSession; reply: string }): ReactNode {
  const client = useClient();
  const can = useCan();
  const s4 = useS4();
  const options = useMemo(() => choices(reply), [reply]);
  const [several, setSeveral] = useState(false);
  const [picked, setPicked] = useState<readonly number[]>([]);
  const [state, setState] = useState<'open' | 'sending' | 'done'>('open');
  if (options.length === 0 || state === 'done') return null;

  const op = (text: string): api.Op =>
    s4 ? { op: 'compose', live: live.live, text, attachments: [], mode: 'send' } : { op: 'prompt', live: live.live, text };
  const ready = state === 'open' && can(op(''));
  const send = async (numbers: readonly number[]) => {
    const text = answer(options, numbers);
    setState('sending');
    const view = await perform(client, op(text), `Send “${text.length > 40 ? `${text.slice(0, 40)}…` : text}”`);
    setState(succeeded(view) ? 'done' : 'open');
  };
  const pick = (n: number) => {
    if (several) setPicked((now) => (now.includes(n) ? now.filter((p) => p !== n) : [...now, n]));
    else void send([n]);
  };

  return (
    <div className="quick-replies" role="group" aria-label="Answer with an option">
      <div className="quick-options">
        {options.map(({ n, label, recommended }) => (
          <button
            key={n}
            type="button"
            className="quick-reply"
            disabled={!ready}
            aria-pressed={several ? picked.includes(n) : undefined}
            onClick={() => pick(n)}
          >
            <b>{n}</b>
            <span>{label}</span>
            {recommended && <small aria-label="recommended">★</small>}
          </button>
        ))}
      </div>
      <div className="quick-more">
        <button
          type="button"
          className="quick-reply"
          aria-pressed={several}
          onClick={() => {
            setSeveral(!several);
            setPicked([]);
          }}
        >
          Pick several
        </button>
        {several && picked.length > 0 && (
          <button type="button" className="button primary small-btn" disabled={!ready} onClick={() => void send(picked)}>
            {answer(options, picked)}
          </button>
        )}
        <button type="button" className="attach-x" onClick={() => setState('done')} aria-label="Hide these options">
          ✕
        </button>
      </div>
    </div>
  );
}
