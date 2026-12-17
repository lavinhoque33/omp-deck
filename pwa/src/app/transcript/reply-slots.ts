import type { ReactNode } from 'react';

/** The prefix is generated per reply and is never taken from the transcript. */
export interface ReplySlots {
  prefix: string;
  original: ReadonlyMap<number, { source: string; alt: string }>;
  render: (index: number) => ReactNode;
}

export function replySlotPattern(slots: ReplySlots): RegExp {
  return new RegExp(`\uE000${slots.prefix}(\\d+)\uE001`, 'g');
}

export function restoreReplySource(source: string, slots: ReplySlots): string {
  return source.replace(replySlotPattern(slots), (literal, index) => slots.original.get(Number(index))?.source ?? literal);
}

export interface MountedReplySlot {
  slot: HTMLElement;
  index: number;
}

/** Touch text nodes only. A user-authored attribute/element can never designate a reply slot. */
export function mountReplySlots(root: Node, slots: ReplySlots): MountedReplySlot[] {
  const pattern = replySlotPattern(slots);
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const texts: Text[] = [];
  while (walker.nextNode()) {
    const node = walker.currentNode as Text;
    if (node.data.includes(slots.prefix) && !node.parentElement?.closest('[data-drawing]')) texts.push(node);
  }
  const mounted = [];
  for (const node of texts) {
    const literal = node.parentElement?.closest('pre,code,kbd,samp,a,button,svg');
    const fragment = document.createDocumentFragment();
    let from = 0;
    for (const match of node.data.matchAll(pattern)) {
      const index = Number(match[1]);
      const original = slots.original.get(index)?.source;
      if (original === undefined) continue;
      fragment.append(node.data.slice(from, match.index));
      if (literal) {
        fragment.append(original);
      } else {
        const slot = document.createElement('span');
        slot.className = 'reply-slot';
        fragment.append(slot);
        mounted.push({ slot, index });
      }
      from = match.index + match[0].length;
    }
    if (from > 0) {
      fragment.append(node.data.slice(from));
      node.replaceWith(fragment);
    }
  }
  return mounted;
}
