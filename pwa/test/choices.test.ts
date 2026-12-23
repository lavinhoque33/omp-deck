// The options a reply ends with, against the vectors the desktop parser answers as well.
import { expect, test } from 'bun:test';
import vectors from '../../crates/deck-core/tests/vectors/choices.json';
import { answer, choices } from '../src/app/transcript/choices.ts';

for (const { name, reply, choices: want } of vectors.replies) {
  test(name, () => expect(choices(reply)).toEqual(want));
}

test('the message names what was picked, in the order it was picked', () => {
  for (const { labels, picked, text } of vectors.answers) {
    const options = labels.map((label, i) => ({ n: i + 1, label, recommended: false }));
    expect(answer(options, picked)).toBe(text);
  }
});
