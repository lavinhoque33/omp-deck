// Answers a notification without the app: one short connection to the desktop that asked, beside
// whatever connection the app has itself (`FEATURE_ANSWER_ONLY`). Runs in the service worker and in
// the Android app's `answer.html`, so it uses no DOM.

import { CLOSE, api } from '../remote/index.ts';
import type { StoredPairing } from './keystore.ts';
import type { Dialer, Link, LinkClose } from './link.ts';

export type AnswerResult =
  /** omp took it. */
  | 'answered'
  /** The question was answered or withdrawn before. */
  | 'gone'
  /** The desktop no longer knows the button (too old, or it restarted). */
  | 'expired'
  /** The desktop could not be reached in time; the button still works. */
  | 'offline'
  /** This phone is not paired with that desktop any more. */
  | 'unpaired'
  /** This phone may no longer control sessions. */
  | 'refused'
  /** The session did not take it; the button still works. */
  | 'failed';

export interface AnswerDeps {
  store: {
    load(id: string): Promise<StoredPairing | null>;
    reserveTimestamp(id: string, nowMs: number): Promise<number>;
  };
  dial: Dialer;
  now(): number;
  /** Waits, for a new attempt. */
  sleep(ms: number): Promise<void>;
}

/** Longer than a relay reconnect of either end; short enough to still be a reply to a tap. */
export const ANSWER_LIMIT_MS = 20_000;
const RETRY_MS = 1_000;

/** Announced instead of the app's features; the desktop keeps the app's own platform and features. */
const FEATURES = [api.FEATURE_S4, api.FEATURE_PUSH_ANSWERS, api.FEATURE_ANSWER_ONLY];

/** Sends the answer behind `token` to `desktop`. A repeat is harmless: the token works once. */
export async function answerPush(desktop: string, token: string, deps: AnswerDeps): Promise<AnswerResult> {
  const until = deps.now() + ANSWER_LIMIT_MS;
  for (;;) {
    const pairing = await deps.store.load(desktop);
    if (pairing === null) return 'unpaired';
    let result: AnswerResult | LinkClose;
    let ts: number;
    try {
      ts = await deps.store.reserveTimestamp(desktop, deps.now());
      result = await attempt(pairing, ts, token, until - deps.now(), deps.dial);
    } finally {
      pairing.secret.fill(0);
    }
    if (typeof result === 'string') return result;
    if (result.code === CLOSE.UPGRADE_REQUIRED) return 'expired';
    // Refused, unless the app connected with a newer timestamp in between.
    if (result.code === CLOSE.UNAUTHORIZED
      && !(result.stage === 'handshake' && ((await deps.store.load(desktop))?.last ?? 0) > ts)) return 'unpaired';
    if (deps.now() + RETRY_MS >= until) return 'offline';
    await deps.sleep(RETRY_MS);
  }
}

/** One connection: its verdict, or how it closed without one. */
function attempt(
  pairing: StoredPairing,
  ts: number,
  token: string,
  limitMs: number,
  dial: Dialer,
): Promise<AnswerResult | LinkClose> {
  const { promise, resolve } = Promise.withResolvers<AnswerResult | LinkClose>();
  let link: Link | null = null;
  const finish = (result: AnswerResult) => {
    clearTimeout(timer);
    resolve(result);
    link?.close(CLOSE.NORMAL);
  };
  const timer = setTimeout(() => finish('offline'), limitMs);
  link = dial(
    {
      url: pairing.url,
      room: pairing.room,
      token: pairing.token,
      secret: pairing.secret,
      gatewayPublic: pairing.gatewayPublic,
      hello: { name: pairing.name, platform: 'Notification', ts, features: FEATURES },
    },
    {
      open: () => undefined,
      message: (records) => {
        try {
          for (const record of records) {
            if (record.kind === 'welcome') {
              const welcome = api.decodeWelcome(record.body);
              if (!welcome.features.includes(api.FEATURE_PUSH_ANSWERS)) return finish('expired');
              link?.send([api.requestRecord(new api.RequestBuilder(welcome).build({ op: 'answer_push', token }))]);
            } else if (record.kind === 'reply') {
              return finish(verdict(api.decodeReply(record.body)));
            }
          }
        } catch {
          finish('failed');
        }
      },
      closed: (info) => {
        clearTimeout(timer);
        resolve(info);
      },
    },
  );
  return promise;
}

function verdict(reply: api.Reply): AnswerResult {
  if ('ok' in reply) return reply.ok.type === 'push_answered' ? reply.ok.result : 'failed';
  switch (reply.err.code) {
    case 'expired':
    case 'unsupported':
    case 'bad_request':
      return 'expired';
    case 'not_allowed':
      return 'refused';
    default:
      return 'failed';
  }
}
