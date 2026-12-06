import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import {
  checkRequest,
  decodeEvent,
  decodeWelcome,
  FEATURE_S4,
  FEATURE_UPDATES_V2,
  PROTOCOL,
  type Request,
  requestJson,
} from '../src/remote/api.ts';
import { utf8 } from '../src/remote/bytes.ts';

const text = readFileSync(new URL('../src/remote/api-updates.json', import.meta.url), 'utf8');
const vectors: {
  protocol: number;
  features: string[];
  messages: { type: 'request' | 'event' | 'welcome'; case: string; json: string }[];
} = JSON.parse(text);

test('updates_v2 vectors match the gateway copy', () => {
  expect(text).toBe(readFileSync(new URL('../../crates/deck-remote/tests/vectors/api-updates.json', import.meta.url), 'utf8'));
  expect(vectors.protocol).toBe(PROTOCOL);
  expect(vectors.features).toEqual([FEATURE_S4, FEATURE_UPDATES_V2]);
});

for (const vector of vectors.messages) {
  test(`${vector.type}: ${vector.case}`, () => {
    if (vector.type === 'request') {
      const request: Request = JSON.parse(vector.json);
      expect(checkRequest(request)).toBeNull();
      expect(requestJson(request)).toBe(vector.json);
    } else {
      const decoded = vector.type === 'event' ? decodeEvent(utf8(vector.json)) : decodeWelcome(utf8(vector.json));
      expect(JSON.stringify(decoded)).toBe(vector.json);
    }
  });
}
