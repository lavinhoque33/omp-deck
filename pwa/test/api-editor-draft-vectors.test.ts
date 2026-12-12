import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { DEVICE_FEATURES } from '../src/app/client.ts';
import {
  checkRequest,
  decodeEvent,
  decodeReply,
  decodeWelcome,
  FEATURE_BOOKMARKS,
  FEATURE_EDITOR_DRAFT,
  opAllowed,
  opClass,
  opJournaled,
  PROTOCOL,
  type Request,
  requestJson,
} from '../src/remote/api.ts';
import { utf8 } from '../src/remote/bytes.ts';

const text = readFileSync(new URL('../src/remote/api-editor-draft.json', import.meta.url), 'utf8');
const vectors: {
  protocol: number;
  features: string[];
  messages: { type: 'request' | 'reply' | 'event' | 'welcome'; case: string; json: string }[];
} = JSON.parse(text);

test('editor_draft vectors match the gateway copy', () => {
  expect(text).toBe(readFileSync(new URL('../../crates/deck-remote/tests/vectors/api-editor-draft.json', import.meta.url), 'utf8'));
  expect(vectors.protocol).toBe(PROTOCOL);
  expect(vectors.features).toEqual([FEATURE_EDITOR_DRAFT]);
});

test('the phone announces editor_draft right after bookmarks', () => {
  expect(FEATURE_EDITOR_DRAFT).toBe('editor_draft');
  const at = DEVICE_FEATURES.indexOf(FEATURE_BOOKMARKS);
  expect(at).toBeGreaterThanOrEqual(0);
  expect(DEVICE_FEATURES[at + 1]).toBe(FEATURE_EDITOR_DRAFT);
});

test('editor_draft is a Control op without a seq', () => {
  const live = { key: 'k', generation: 1 };
  const op = { op: 'editor_draft', live } as const;
  expect(opClass(op)).toBe('control');
  expect(opJournaled(op)).toBe(false);
  expect(opAllowed(op, { control: false, manage: true })).toBe(false);
  expect(opAllowed(op, { control: true, manage: false })).toBe(true);
  expect(checkRequest({ id: 1, seq: null, op })).toBeNull();
  expect(checkRequest({ id: 1, seq: 4, op })).toBe('editor_draft takes no seq');
});

test('the reply keeps the exact multiline text and a whole image count', () => {
  const body = { id: 7, ok: { type: 'editor_draft', text: 'a\r\n\n  b\t\u00e9\ud83d\ude00 ', images: 2 } } as const;
  expect(decodeReply(utf8(JSON.stringify(body)))).toEqual(body);
  for (const images of [-1, 1.5, 2 ** 32, '2']) {
    expect(() => decodeReply(utf8(JSON.stringify({ id: 7, ok: { type: 'editor_draft', text: '', images } })))).toThrow();
  }
  expect(() => decodeReply(utf8(JSON.stringify({ id: 7, ok: { type: 'editor_draft', images: 0 } })))).toThrow();
});

for (const vector of vectors.messages) {
  test(`${vector.type}: ${vector.case}`, () => {
    if (vector.type === 'request') {
      const request: Request = JSON.parse(vector.json);
      expect(checkRequest(request)).toBeNull();
      expect(requestJson(request)).toBe(vector.json);
    } else {
      const decoded =
        vector.type === 'event' ? decodeEvent(utf8(vector.json)) : vector.type === 'reply' ? decodeReply(utf8(vector.json)) : decodeWelcome(utf8(vector.json));
      expect(JSON.stringify(decoded)).toBe(vector.json);
    }
  });
}
