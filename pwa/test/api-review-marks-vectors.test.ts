import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { checkRequest, decodeEvent, decodeReply, type Request, requestJson } from '../src/remote/api.ts';
import { utf8 } from '../src/remote/bytes.ts';

const { messages }: { messages: { type: 'request' | 'reply' | 'event'; case: string; json: string }[] } = JSON.parse(
  readFileSync(new URL('../../crates/deck-remote/tests/vectors/api-review-marks.json', import.meta.url), 'utf8'),
);

for (const vector of messages) {
  test(`${vector.type}: ${vector.case}`, () => {
    if (vector.type === 'request') {
      const request: Request = JSON.parse(vector.json);
      expect(checkRequest(request)).toBeNull();
      expect(requestJson(request)).toBe(vector.json);
    } else {
      const decoded = vector.type === 'event' ? decodeEvent(utf8(vector.json)) : decodeReply(utf8(vector.json));
      // The same members, whatever their order.
      expect(decoded as unknown).toEqual(JSON.parse(vector.json));
    }
  });
}
