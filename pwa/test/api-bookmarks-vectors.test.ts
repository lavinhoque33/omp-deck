import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { DEVICE_FEATURES } from '../src/app/client.ts';
import {
  checkRequest,
  decodeEvent,
  decodeWelcome,
  FEATURE_BOOKMARKS,
  FEATURE_S4,
  PROTOCOL,
  type Request,
  requestJson,
} from '../src/remote/api.ts';
import { utf8 } from '../src/remote/bytes.ts';

const text = readFileSync(new URL('../src/remote/api-bookmarks.json', import.meta.url), 'utf8');
const vectors: {
  protocol: number;
  features: string[];
  messages: { type: 'request' | 'event' | 'welcome'; case: string; json: string }[];
} = JSON.parse(text);

test('bookmarks vectors match the gateway copy', () => {
  expect(text).toBe(readFileSync(new URL('../../crates/deck-remote/tests/vectors/api-bookmarks.json', import.meta.url), 'utf8'));
  expect(vectors.protocol).toBe(PROTOCOL);
  expect(vectors.features).toEqual([FEATURE_S4, FEATURE_BOOKMARKS]);
  expect(DEVICE_FEATURES).toContain(FEATURE_BOOKMARKS);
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
