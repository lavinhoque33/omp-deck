import { describe, expect, test } from 'bun:test';
import { linkParts } from '../src/app/ui/links.ts';

describe('links of an ask question', () => {
  test('Markdown links and bare web addresses open, everything else stays text', () => {
    expect(linkParts('See [the plan](https://example.com/plan) or https://example.com/raw now')).toEqual([
      { text: 'See ' },
      { text: 'the plan', href: 'https://example.com/plan' },
      { text: ' or ' },
      { text: 'https://example.com/raw', href: 'https://example.com/raw' },
      { text: ' now' },
    ]);
    const literal = '[run](javascript:alert(1)) or [file](file:///etc/passwd), arr[0](x)';
    expect(linkParts(literal)).toEqual([{ text: literal }]);
    expect(linkParts('')).toEqual([]);
  });
});
