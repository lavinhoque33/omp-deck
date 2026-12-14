// Rich block rendering semantics adapted from oh-my-pi 19.6.1 packages/tui/src/text/markdown/render.ts
// (MIT, see pwa/THIRD_PARTY_LICENSES). Presentation and interaction are local to OmpDeck.
import { escapeHtml } from "../lib/format";
import { Lexer, type MarkedExtension, type Parser, type Token, type Tokens } from "../pi-utils/marked";
import { DIRECTIVES, GROUP_MEMBER, INLINE_TAGS, isDirective, type DirectiveToken } from "./directives";

const CALLOUT_ICONS = {
	note: "ⓘ",
	tip: "✦",
	important: "❕",
	warning: "⚠",
	caution: "⊗",
	insight: "◇",
};

function title(parser: Parser, token: DirectiveToken, fallback = ""): string {
	return token.title ? parser.parseInline(token.titleTokens) : fallback;
}

function heading(contents: string): string {
	return contents ? `<div class="tr-rich-title">${contents}</div>` : "";
}

function body(contents: string): string {
	return `<div class="tr-rich-body">${contents}</div>`;
}

/** Stable identity for native controls across Markdown replacements. */
function richKey(kind: string, label: string): string {
	return ` data-rich-key="${kind}:${escapeHtml(label)}"`;
}

function fold(parser: Parser, token: DirectiveToken, blocks: Token[], card: boolean): string {
	const kind = card ? "card" : "fold";
	return `<details class="tr-rich tr-rich-${kind}"${richKey(kind, token.title)}${card ? " open" : ""}>` +
		`<summary class="tr-rich-title">${title(parser, token, card ? "Card" : DIRECTIVES.details.label)}</summary>` +
		`${body(parser.parse(blocks))}</details>\n`;
}

interface Panel {
	readonly member: DirectiveToken;
	blocks: Token[];
}

/** A group's leading prose joins its first member; later prose joins the preceding member. */
function groupPanels(token: DirectiveToken): Panel[] {
	const member = GROUP_MEMBER[token.name];
	if (!member) return [{ member: token, blocks: token.tokens }];
	const panels: Panel[] = [];
	let leading: Token[] | undefined;
	for (const child of token.tokens) {
		if (isDirective(child) && child.name === member) {
			panels.push({ member: child, blocks: leading ? leading.concat(child.tokens) : child.tokens });
			leading = undefined;
		} else {
			const panel = panels.at(-1);
			if (!panel) (leading ??= []).push(child);
			else {
				if (panel.blocks === panel.member.tokens) panel.blocks = panel.blocks.slice();
				panel.blocks.push(child);
			}
		}
	}
	return panels;
}

/** A button label can retain its inline formatting, but cannot contain a link. */
function withoutLinks(tokens: Token[]): Token[] {
	let result: Token[] | undefined;
	for (const [index, token] of tokens.entries()) {
		const nested = (token as Tokens.Generic).tokens;
		const children = nested ? withoutLinks(nested) : undefined;
		if (token.type === "link" && children) (result ??= tokens.slice(0, index)).push(...children);
		else if (children !== nested) (result ??= tokens.slice(0, index)).push({ ...token, tokens: children });
		else result?.push(token);
	}
	return result ?? tokens;
}

function tabs(parser: Parser, token: DirectiveToken, panels: Panel[]): string {
	const groupTitle = token.name === "tabs" ? token.title : "";
	const groupHeading = groupTitle ? title(parser, token) : "";
	let buttons = "";
	let contents = "";
	for (const [index, panel] of panels.entries()) {
		const selected = index === 0;
		const member = panel.member;
		const label = member.title ? parser.parseInline(withoutLinks(member.titleTokens)) : `Tab ${index + 1}`;
		buttons += `<button class="tr-rich-tab" type="button" role="tab"${richKey("tab", member.title)} ` +
			`aria-selected="${selected}" tabindex="${selected ? 0 : -1}">${label}</button>`;
		contents += `<div class="tr-rich-tabpanel" role="tabpanel"${richKey("tabpanel", member.title)} tabindex="0"` +
			`${selected ? "" : " hidden"}>${parser.parse(panel.blocks)}</div>`;
	}
	const label = groupTitle ? ` aria-label="${escapeHtml(inlinePlain(token.titleTokens) || "Tabs")}"` : ' aria-label="Tabs"';
	return `<div class="tr-rich tr-rich-tabs"${richKey("tabs", groupTitle)}>${heading(groupHeading)}` +
		`<div class="tr-rich-tablist" role="tablist"${label}>${buttons}</div>${contents}</div>\n`;
}

const STEP_MARKER = /^(✓|✔|\[[xX]\]|✗|✘|\[!\]|○|\[ \])\s+/;
const STEP_STATUS = {
	"✓": "done", "✔": "done", "[x]": "done", "[X]": "done",
	"✗": "failed", "✘": "failed", "[!]": "failed", "○": "pending", "[ ]": "pending",
} as const;
const STEP_LOOK = {
	done: { symbol: "✓", label: "Done" },
	failed: { symbol: "✗", label: "Failed" },
	pending: { symbol: "○", label: "Pending" },
} as const;

function stepOf(item: Tokens.ListItem): { status: keyof typeof STEP_LOOK; blocks: Token[] } {
	if (item.task) {
		return {
			status: item.checked ? "done" : "pending",
			blocks: item.tokens[0]?.type === "checkbox" ? item.tokens.slice(1) : item.tokens,
		};
	}
	const index = item.tokens.findIndex(child => child.type !== "space");
	const first = item.tokens[index] as Tokens.Text | Tokens.Paragraph | undefined;
	const lead = first?.tokens?.[0];
	const text = lead?.type === "text" ? lead as Tokens.Text : undefined;
	const marker = text && STEP_MARKER.exec(text.text);
	if (!first?.tokens || !text || !marker) return { status: "pending", blocks: item.tokens };
	const length = marker[0].length;
	const stripped = { ...text, text: text.text.slice(length), raw: text.raw.slice(length) };
	const blocks = item.tokens.slice();
	blocks[index] = { ...first, tokens: [stripped, ...first.tokens.slice(1)] };
	return { status: STEP_STATUS[marker[1] as keyof typeof STEP_STATUS], blocks };
}

function steps(parser: Parser, list: Tokens.List, start: number): string {
	const items = list.items.map((item, index) => {
		const { status, blocks } = stepOf(item);
		const { symbol, label } = STEP_LOOK[status];
		return `<li class="tr-rich-step" data-status="${status}"><span class="tr-rich-step-status">` +
			`<span role="img" aria-label="${label}">${symbol}</span> <span aria-hidden="true">${start + index}.</span>` +
			`</span>${body(parser.parse(blocks))}</li>`;
	});
	return `<ol class="tr-rich-step-list" role="list"${start > 1 ? ` start="${start}"` : ""}>${items.join("")}</ol>`;
}

/** Plain text for stat values, tree labels and accessible names. */
function inlinePlain(tokens: readonly Token[]): string {
	let text = "";
	for (const token of tokens as readonly Tokens.Generic[]) {
		if (token.tokens && token.type !== "text") text += inlinePlain(token.tokens);
		else text += typeof token.text === "string" ? token.text : token.raw;
	}
	return text;
}

const STAT_NUMBER = /^([-+]?\d+(?:\.\d+)?)(.*)$/s;
function statDelta(before: string, after: string): number | undefined {
	const from = STAT_NUMBER.exec(before.trim());
	const to = STAT_NUMBER.exec(after.trim());
	if (!from || !to || from[2]!.trim() !== to[2]!.trim()) return undefined;
	const base = Number(from[1]);
	if (base === 0) return undefined;
	const percent = Math.round(((Number(to[1]) - base) / base) * 100);
	return Number.isFinite(percent) && percent !== 0 ? percent : undefined;
}

function statTile(parser: Parser, lexer: Lexer, item: Tokens.ListItem): string {
	const source = item.text.replace(/\s*\n\s*/g, " ").trim();
	const cut = source.lastIndexOf(" · ");
	const value = cut < 0 ? source : source.slice(0, cut);
	const label = cut < 0 ? "" : source.slice(cut + 3);
	const arrow = /\s(?:→|->)\s/.exec(value);
	let contents: string;
	if (arrow) {
		const before = lexer.inlineTokens(value.slice(0, arrow.index));
		const after = lexer.inlineTokens(value.slice(arrow.index + arrow[0].length));
		const delta = statDelta(inlinePlain(before), inlinePlain(after));
		contents = `<span class="tr-rich-stat-before">${parser.parseInline(before)}</span> ` +
			'<span class="tr-rich-stat-arrow">→</span> ' +
			`<strong class="tr-rich-stat-value">${parser.parseInline(after)}</strong>`;
		if (delta !== undefined) {
			contents += ` <span class="tr-rich-stat-delta" data-direction="${delta < 0 ? "down" : "up"}">` +
				`${delta < 0 ? "−" : "+"}${Math.abs(delta)}%</span>`;
		}
	} else contents = `<strong class="tr-rich-stat-value">${parser.parseInline(lexer.inlineTokens(value))}</strong>`;
	if (label) contents += ` <span class="tr-rich-stat-label">${parser.parseInline(lexer.inlineTokens(label))}</span>`;
	return `<div class="tr-rich-stat">${contents}</div>`;
}

function tree(parser: Parser, list: Tokens.List): string {
	const items = list.items.map(item => {
		const children: Tokens.List[] = [];
		const others: Token[] = [];
		let label: Token[] | undefined;
		for (const block of item.tokens) {
			if (block.type === "space" || block.type === "checkbox") continue;
			if (block.type === "list") children.push(block as Tokens.List);
			else if (!label && (block.type === "text" || block.type === "paragraph")) {
				label = (block as Tokens.Text | Tokens.Paragraph).tokens ?? [];
			} else others.push(block);
		}
		const directory = children.length > 0 || (label && inlinePlain(label).trimEnd().endsWith("/"));
		return `<li class="tr-rich-tree-node" data-kind="${directory ? "folder" : "file"}">` +
			`<span class="tr-rich-tree-label">${label ? parser.parseInline(label) : ""}</span>` +
			`${parser.parse(others)}${children.map(child => tree(parser, child)).join("")}</li>`;
	});
	return `<ul class="tr-rich-tree-list" role="list">${items.join("")}</ul>`;
}

function listBlock(parser: Parser, token: DirectiveToken): string {
	let nextStep = 1;
	let lexer: Lexer | undefined;
	let contents = "";
	let ordinary: Token[] = [];
	for (const child of token.tokens) {
		if (child.type !== "list") {
			ordinary.push(child);
			continue;
		}
		contents += parser.parse(ordinary);
		ordinary = [];
		const list = child as Tokens.List;
		if (token.name === "steps") {
			contents += steps(parser, list, nextStep);
			nextStep += list.items.length;
		} else if (token.name === "stats") {
			const inlineLexer = lexer ??= new Lexer(parser.options);
			contents += `<div class="tr-rich-stat-list">${list.items.map(item => statTile(parser, inlineLexer, item)).join("")}</div>`;
		} else contents += tree(parser, list);
	}
	return `<div class="tr-rich tr-rich-${token.name}">${heading(title(parser, token))}${contents}${parser.parse(ordinary)}</div>\n`;
}

export const richRenderers: MarkedExtension = {
	extensions: [
		{
			name: "directive",
			renderer(token) {
				if (!isDirective(token)) return false;
				const parser = this.parser;
				const spec = DIRECTIVES[token.name];
				switch (spec.kind) {
					case "callout": {
						const icon = CALLOUT_ICONS[token.name as keyof typeof CALLOUT_ICONS];
						const caption = `<span class="tr-rich-icon" aria-hidden="true">${icon}</span> ${title(parser, token, spec.label)}`;
						return `<aside class="tr-rich tr-rich-callout" data-tone="${spec.tone}">` +
							`${heading(caption)}${body(parser.parse(token.tokens))}</aside>\n`;
					}
					case "fold":
						return fold(parser, token, token.tokens, false);
					case "tabs":
					case "tab":
					case "columns":
					case "column":
					case "cards":
					case "card": {
						const panels = groupPanels(token);
						if (!panels.length) return heading(title(parser, token)) + parser.parse(token.tokens);
						if (spec.kind === "tabs" || spec.kind === "tab") return tabs(parser, token, panels);
						if (spec.kind === "cards" || spec.kind === "card") {
							const cards = panels.map(panel => fold(parser, panel.member, panel.blocks, true)).join("");
							return `<div class="tr-rich tr-rich-cards">${spec.kind === "cards" ? heading(title(parser, token)) : ""}${cards}</div>\n`;
						}
						const columns = panels.map(({ member, blocks }) => `<div class="tr-rich-column">` +
							`${heading(title(parser, member))}${body(parser.parse(blocks))}</div>`).join("");
						return `<div class="tr-rich tr-rich-columns">${spec.kind === "columns" ? heading(title(parser, token)) : ""}${columns}</div>\n`;
					}
					case "steps":
					case "stats":
					case "tree":
						return listBlock(parser, token);
				}
			},
		},
		{
			name: "tag",
			renderer(token) {
				const tag = INLINE_TAGS[token.name];
				return `<span class="tr-rich-tag" data-tone="${tag!.tone}">${tag!.label}</span>`;
			},
		},
	],
};

interface TabParts {
	buttons: HTMLButtonElement[];
	panels: HTMLElement[];
}

function tabParts(group: HTMLElement): TabParts {
	return {
		buttons: Array.from(group.querySelectorAll<HTMLButtonElement>(":scope > .tr-rich-tablist > .tr-rich-tab")),
		panels: Array.from(group.querySelectorAll<HTMLElement>(":scope > .tr-rich-tabpanel")),
	};
}

function selectTab({ buttons, panels }: TabParts, index: number): void {
	buttons.forEach((button, i) => {
		const selected = i === index;
		button.setAttribute("aria-selected", String(selected));
		button.tabIndex = selected ? 0 : -1;
		panels[i]!.hidden = !selected;
	});
}

const RICH_KEY = "[data-rich-key]";
function richKeys(root: HTMLElement): Map<HTMLElement, string> {
	const keys = new Map<HTMLElement, string>();
	const counts = new Map<string, number>();
	for (const element of root.querySelectorAll<HTMLElement>(RICH_KEY)) {
		const parent = element.parentElement?.closest<HTMLElement>(RICH_KEY);
		const identity = `${parent ? keys.get(parent) ?? "" : ""}/${JSON.stringify(element.dataset["richKey"])}`;
		const count = (counts.get(identity) ?? 0) + 1;
		counts.set(identity, count);
		keys.set(element, `${identity}:${count}`);
	}
	return keys;
}

/** Replace only generated markup, retaining local native state and re-linking scoped tab/panel IDs. */
export function setRichHtml(root: HTMLDivElement, html: string, id: string): void {
	if (!html.includes(' data-rich-key="')) {
		root.innerHTML = html;
		return;
	}
	const previous = new Map<string, HTMLElement>();
	for (const [element, key] of richKeys(root)) previous.set(key, element);
	const active = root.ownerDocument.activeElement;
	root.innerHTML = html;
	const keys = richKeys(root);
	let groupIndex = 0;
	let focus: HTMLElement | undefined;
	for (const [element, key] of keys) {
		const prior = previous.get(key);
		if (prior === active) focus = element;
		if (element instanceof HTMLDetailsElement && prior instanceof HTMLDetailsElement) {
			element.open = prior.open;
			if (prior.firstElementChild === active) focus = element.querySelector<HTMLElement>(":scope > summary") ?? undefined;
		}
		if (!element.classList.contains("tr-rich-tabs")) continue;
		const parts = tabParts(element);
		const groupId = `${id}-tabset-${groupIndex++}`;
		const selected = parts.panels.findIndex(panel => {
			const priorPanel = previous.get(keys.get(panel)!);
			return priorPanel !== undefined && !priorPanel.hidden;
		});
		parts.buttons.forEach((button, index) => {
			const panel = parts.panels[index]!;
			button.id = `${groupId}-tab-${index}`;
			panel.id = `${groupId}-panel-${index}`;
			button.setAttribute("aria-controls", panel.id);
			panel.setAttribute("aria-labelledby", button.id);
		});
		selectTab(parts, Math.max(0, selected));
	}
	focus?.focus({ preventScroll: true });
}

/** Mouse, touch and native button keyboard activation share this delegated path. */
export function activateRichTab(root: HTMLDivElement, target: EventTarget, key?: string): boolean {
	if (!(target instanceof Element)) return false;
	const button = target.closest<HTMLButtonElement>("button.tr-rich-tab");
	const group = button?.closest<HTMLElement>(".tr-rich-tabs");
	if (!button || !group || !root.contains(group)) return false;
	const parts = tabParts(group);
	const index = parts.buttons.indexOf(button);
	if (index < 0) return false;
	const count = parts.buttons.length;
	let next: number;
	switch (key) {
		case undefined: next = index; break;
		case "ArrowLeft": next = (index + count - 1) % count; break;
		case "ArrowRight": next = (index + 1) % count; break;
		case "Home": next = 0; break;
		case "End": next = count - 1; break;
		default: return false;
	}
	selectTab(parts, next);
	if (key !== undefined) parts.buttons[next]!.focus();
	return true;
}
