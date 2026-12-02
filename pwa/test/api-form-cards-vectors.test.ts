// The phone reads the same additive vectors as the gateway without changing the frozen form vectors.
import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { DEVICE_FEATURES } from '../src/app/client.ts';
import {
  ApiDecodeError,
  ApiRequestError,
  checkRequest,
  decodeEvent,
  decodeWelcome,
  FEATURE_FORM,
  FEATURE_FORM_CARDS,
  FEATURE_S4,
  PROTOCOL,
  type Event,
  type Request,
  requestJson,
} from '../src/remote/api.ts';
import { utf8 } from '../src/remote/bytes.ts';

interface FormCardVectors {
  protocol: number;
  features: string[];
  messages: { type: 'request' | 'event' | 'welcome'; case: string; json: string }[];
  rejected_requests: { case: string; json: string; error: string; id: number }[];
}

const text = readFileSync(new URL('../src/remote/api-form-cards.json', import.meta.url), 'utf8');
const vectors: FormCardVectors = JSON.parse(text);

test('the form_cards vectors match the Rust copy and DeviceHello supports their features', () => {
  expect(text).toBe(readFileSync(new URL('../../crates/deck-remote/tests/vectors/api-form-cards.json', import.meta.url), 'utf8'));
  expect(vectors.protocol).toBe(PROTOCOL);
  expect(vectors.features).toEqual([FEATURE_S4, FEATURE_FORM, FEATURE_FORM_CARDS]);
  expect(DEVICE_FEATURES).toContain(FEATURE_FORM_CARDS);
});

for (const vector of vectors.messages) {
  test(`${vector.type}: ${vector.case}`, () => {
    if (vector.type === 'request') {
      const request: Request = JSON.parse(vector.json);
      expect(checkRequest(request)).toBeNull();
      expect(requestJson(request)).toBe(vector.json);
    } else {
      const decoded = vector.type === 'event' ? decodeEvent(utf8(vector.json)) : decodeWelcome(utf8(vector.json));
      expect(decoded).toEqual(JSON.parse(vector.json));
      expect(JSON.stringify(decoded)).toBe(vector.json);
    }
  });
}

for (const vector of vectors.rejected_requests) {
  test(`${vector.error}: ${vector.case}`, () => {
    const request: Request = JSON.parse(vector.json);
    expect(checkRequest(request)).not.toBeNull();
    expect(() => requestJson(request)).toThrow(ApiRequestError);
  });
}

test('an empty card-answer list is omitted exactly like an older form answer', () => {
  const vector = vectors.messages.find((entry) => entry.type === 'request' && entry.json.includes('"cards"'))!;
  const request: Request = JSON.parse(vector.json);
  if (request.op.op !== 'answer_ui' || request.op.value.type !== 'form') throw new Error('missing card answer');
  request.op.value.cards = [];
  expect(requestJson(request)).toBe(vector.json.replace(',"cards":[true,false,null]', ''));
});

test('a live card is not allowed to contain a form field reference', () => {
  const vector = vectors.messages.find((entry) => entry.type === 'event')!;
  const message: Event = JSON.parse(vector.json);
  if (message.type !== 'feed' || message.value.feed !== 'live') throw new Error('missing live form');
  const card = message.value.sessions[0]?.pending_ui?.[0]?.form?.cards?.[0];
  const malformed = { ...card, blocks: [{ kind: 'field', index: 0 }] };
  expect(() => decodeEvent(utf8(vector.json.replace(JSON.stringify(card), JSON.stringify(malformed))))).toThrow(ApiDecodeError);
});
