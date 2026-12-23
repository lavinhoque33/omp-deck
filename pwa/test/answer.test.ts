// A notification's answer: one connection beside the app's, retried while the desktop is away, and
// what each refusal means for the button.

import { describe, expect, test } from 'bun:test';
import { ANSWER_LIMIT_MS, type AnswerResult, answerPush } from '../src/app/answer.ts';
import type { StoredPairing } from '../src/app/keystore.ts';
import type { LinkClose, LinkEvents } from '../src/app/link.ts';
import { type AppRecord, CLOSE, type DeviceHello, api } from '../src/remote/index.ts';

const DESKTOP = 'ab'.repeat(32);
const TOKEN = 'dG9rZW4';
const utf8 = (value: unknown) => new TextEncoder().encode(JSON.stringify(value)) as Uint8Array<ArrayBuffer>;

const WELCOME: api.Welcome = {
  protocol: 1,
  gateway_version: '0.42.0',
  epoch: '00112233445566778899aabbccddeeff',
  device: 'd-0123456789abcdef',
  name: 'Pixel',
  permissions: { control: true, manage: false },
  next_seq: 1,
  limits: { max_message: 1 << 20, window_bytes: 1 << 20, window_messages: 32, max_inflight: 32, max_views: 4, max_feeds: 16 },
  features: [api.FEATURE_S4, api.FEATURE_PUSH_ANSWERS],
};

/** What the desktop does with one connection. */
type Script = (events: LinkEvents, sent: AppRecord[]) => void;

const closes = (code: number, stage: LinkClose['stage']): Script => (events) => events.closed({ code, reason: '', stage, error: null });

/** Welcomes the phone and answers its request with `reply`. */
const replies = (reply: object, features = WELCOME.features): Script => (events, sent) => {
  events.message([{ kind: 'welcome', body: utf8({ ...WELCOME, features }) }], 1);
  const [request] = sent;
  if (request?.kind !== 'request') return;
  const { id, op } = JSON.parse(new TextDecoder().decode(request.body)) as { id: number; op: unknown };
  expect(op).toEqual({ op: 'answer_push', token: TOKEN });
  events.message([{ kind: 'reply', body: utf8({ id, ...reply }) }], 1);
};

interface Phone {
  result: Promise<AnswerResult>;
  hellos: DeviceHello[];
  /** How long it waited between attempts. */
  elapsed(): number;
  /** Something else on the phone connected with a newer timestamp. */
  overtake(): void;
}

function phone(scripts: Script[], paired = true): Phone {
  let now = 1_000;
  let last = 500;
  const hellos: DeviceHello[] = [];
  const result = answerPush(DESKTOP, TOKEN, {
    store: {
      async load(id) {
        expect(id).toBe(DESKTOP);
        const pairing: StoredPairing = {
          secret: new Uint8Array(32).fill(5),
          gatewayPublic: new Uint8Array(32).fill(6),
          url: 'wss://relay.example',
          room: new Uint8Array(16),
          token: new Uint8Array(32),
          device: 'd-0123456789abcdef',
          gateway: 'desk',
          name: 'Pixel',
          last,
          pairedUnixMs: 10,
        };
        return paired ? pairing : null;
      },
      async reserveTimestamp(_id, at) {
        last = Math.max(at, last + 1);
        return last;
      },
    },
    dial(target, events) {
      hellos.push(target.hello);
      const script = scripts.length > 1 ? scripts.shift() : scripts[0];
      const sent: AppRecord[] = [];
      queueMicrotask(() => script?.(events, sent));
      return { send: (records) => sent.push(...records), close: () => undefined };
    },
    now: () => now,
    async sleep(ms) {
      now += ms;
    },
  });
  return {
    result,
    hellos,
    elapsed: () => now - 1_000,
    overtake: () => {
      last += 10;
    },
  };
}

describe('answering a notification', () => {
  test('sends the token once on its own connection, which the desktop tells from the app', async () => {
    const run = phone([replies({ ok: { type: 'push_answered', result: 'answered' } })]);
    expect(await run.result).toBe('answered');
    expect(run.hellos).toHaveLength(1);
    expect(run.hellos[0]?.features).toContain(api.FEATURE_ANSWER_ONLY);
  });

  test('says what became of a question that cannot be answered any more', async () => {
    const cases: [object, AnswerResult][] = [
      [{ ok: { type: 'push_answered', result: 'gone' } }, 'gone'],
      [{ err: { code: 'expired' } }, 'expired'],
      [{ err: { code: 'not_allowed', need: 'control' } }, 'refused'],
      [{ err: { code: 'failed', message: 'x' } }, 'failed'],
    ];
    for (const [reply, expected] of cases) expect(await phone([replies(reply)]).result).toBe(expected);
    // An older desktop never sees the token.
    expect(await phone([replies({ ok: { type: 'unit' } }, [api.FEATURE_S4])]).result).toBe('expired');
  });

  test('waits for a desktop that is reconnecting, and gives up in time', async () => {
    const away = closes(CLOSE.GATEWAY_OFFLINE, 'admission');
    const back = phone([away, closes(1006, 'socket'), replies({ ok: { type: 'push_answered', result: 'answered' } })]);
    expect(await back.result).toBe('answered');
    const gone = phone([away]);
    expect(await gone.result).toBe('offline');
    expect(gone.elapsed()).toBeLessThan(ANSWER_LIMIT_MS);
  });

  test('a removed phone is told so; a handshake the app overtook is tried again', async () => {
    expect(await phone([], false).result).toBe('unpaired');
    expect(await phone([closes(CLOSE.UNAUTHORIZED, 'admission')]).result).toBe('unpaired');
    expect(await phone([closes(CLOSE.UNAUTHORIZED, 'handshake')]).result).toBe('unpaired');
    const run: Phone = phone([
      (events) => {
        run.overtake();
        closes(CLOSE.UNAUTHORIZED, 'handshake')(events, []);
      },
      replies({ ok: { type: 'push_answered', result: 'answered' } }),
    ]);
    expect(await run.result).toBe('answered');
  });
});
