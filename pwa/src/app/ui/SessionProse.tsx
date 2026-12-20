import { type ReactNode, useEffect, useState } from 'react';
import type { api } from '../../remote/index.ts';
import { useCan, useClient } from './hooks.ts';
import { isLiteralResult } from '../transcript/prose.ts';
import { InlineProse, ProsePreview } from './Prose.tsx';

type Source = Extract<api.Op, { op: 'last_reply' | 'prose' }>;
type Text = Extract<api.Resp, { type: 'text' }>;

/** Only mounted for the selected detail, never for a list of session or tree rows. */
export function SessionProse({ source, fallback }: { source: Source; fallback: string }): ReactNode {
  const client = useClient();
  const allowed = useCan()(source);
  const [result, setResult] = useState<Text | null>();
  const { session } = source;
  const entry = source.op === 'prose' ? source.entry : undefined;
  useEffect(() => {
    if (!allowed) return;
    let current = true;
    setResult(undefined);
    const op: Source = entry === undefined ? { op: 'last_reply', session } : { op: 'prose', session, entry };
    void client.request(op).then(
      (reply) => { if (current) setResult(reply.type === 'text' ? reply : null); },
      () => { if (current) setResult(null); },
    );
    return () => { current = false; };
  }, [allowed, client, session, entry]);
  if (!allowed || result == null) {
    if (!fallback && (!allowed || result === null)) return null;
    return <div className="node-text" aria-busy={allowed && result === undefined}>
      {!fallback ? 'Loading prompt…' : isLiteralResult(fallback) ? fallback : <InlineProse text={fallback} />}
    </div>;
  }
  return (
    <div className="node-text session-prose">
      {result.truncated ? (
        <><small className="muted">Truncated source</small><pre>{result.text}</pre></>
      ) : isLiteralResult(result.text) ? <pre className="prose-source">{result.text}</pre> : <ProsePreview text={result.text} />}
    </div>
  );
}
