// Vendored from oh-my-pi packages/collab-web/src/components/transcript/Markdown.tsx @ 1ff12a7873c8d2eda8bb4447dd9df4dbd10377ce (MIT, see pwa/THIRD_PARTY_LICENSES).
// Local changes: lazy KaTeX, omp rich blocks and tags, and a settled prefix for streaming.
import type { MarkedOptions, Token } from "../pi-utils/marked";
import { Marked } from "../pi-utils/marked";
import { listMayContinueAt } from "../pi-utils/marked-list";
import type { ReactNode } from "react";
import { memo, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { DrawingPreview } from "../../../app/transcript/DrawingPreview";
import { mountReplySlots, type MountedReplySlot, type ReplySlots } from "../../../app/transcript/reply-slots";
import { drawingSlot, rawDrawingBlock, rawDrawingInline } from "./drawing-markdown";
import { escapeHtml } from "../lib/format";
import { alertExtension, detailsExtension, directiveExtension, inlineTagExtension, isDirective } from "./directives";
import { loadKatex, mathExtension, takeMathPending } from "./math";
import { activateRichTab, richRenderers, setRichHtml } from "./rich";

function unescapeHtml(raw: string): string {
	const parseCodePoint = (value: number): string => {
		if (Number.isFinite(value) && value >= 0 && value <= 0x10ffff) {
			try {
				return String.fromCodePoint(value);
			} catch {}
		}
		return "";
	};

	return raw.replace(/&(amp|lt|gt|quot|apos|nbsp|#\d+|#x[0-9a-fA-F]+);/gi, (match, entity) => {
		const lower = entity.toLowerCase();
		switch (lower) {
			case "nbsp":
				return " ";
			case "lt":
				return "<";
			case "gt":
				return ">";
			case "quot":
				return '"';
			case "apos":
				return "'";
			case "amp":
				return "&";
			default: {
				if (lower.startsWith("#x")) {
					return parseCodePoint(Number.parseInt(lower.slice(2), 16));
				}
				if (lower.startsWith("#")) {
					return parseCodePoint(Number(lower.slice(1)));
				}
				return match;
			}
		}
	});
}
export function safeHref(href: string): string | null {
	const trimmed = href.trim();
	let protocol: string;
	try {
		// Resolve the scheme exactly as the browser will: the URL parser strips leading
		// C0 controls and embedded tab/newline that a text check would carry through.
		({ protocol } = new URL(trimmed, "https://relative.invalid/"));
	} catch {
		return null;
	}
	if (protocol === "https:" || protocol === "http:" || protocol === "mailto:") return trimmed;
	return null; // unknown scheme (javascript:, data:, …)
}

const proseOptions = {
	gfm: true,
	breaks: true,
	renderer: {
		// Raw HTML tokens (block + inline both arrive here) are escaped, never emitted.
		html({ text }) {
			const cleaned = text.replace(/<\/?(?:advisory|span|text)\b(?:\s[^>]*)?\s*\/?>/gi, "");
			if (cleaned === "") return "";
			return escapeHtml(unescapeHtml(cleaned));
		},
		image({ text }) {
			// An unresolved Markdown image is a caption, not an automatic URL request.
			return escapeHtml(unescapeHtml(text));
		},
		link({ href, title, tokens }) {
			const inner = this.parser.parseInline(tokens);
			const url = safeHref(href);
			if (url === null) return inner;
			const titleAttr = title ? ` title="${escapeHtml(title)}"` : "";
			return `<a href="${escapeHtml(url)}"${titleAttr} target="_blank" rel="noopener noreferrer">${inner}</a>`;
		},
	},
} satisfies MarkedOptions;

const richExtensions = [directiveExtension, alertExtension, detailsExtension, inlineTagExtension];
const prose = new Marked(proseOptions);
prose.use(mathExtension, { extensions: richExtensions }, richRenderers);

const linkedProse = new Marked(proseOptions);
// Inline labels can live inside buttons: no links, controls, mounts, or block markup.
const inlineProse = new Marked({
	...proseOptions,
	renderer: {
		...proseOptions.renderer,
		link({ tokens }) {
			return this.parser.parseInline(tokens);
		},
	},
});

/** `links` keeps them as anchors, for text outside a button. */
export function renderInlineProse(text: string, links = false): string {
	try {
		return (links ? linkedProse : inlineProse).parseInline(text);
	} catch {
		return escapeHtml(text);
	}
}

const md = new Marked({
	...proseOptions,
	renderer: {
		...proseOptions.renderer,
		code({ raw, lang, text }) {
			const language = lang?.toLowerCase();
			if (language !== "html" && language !== "htm" && language !== "svg") return false;
			// Leave the open tail as code while a response is streaming.
			const fence = raw.trimStart().match(/^(`{3,}|~{3,})/)?.[1];
			if (!fence || !new RegExp(`\\n {0,3}${fence[0]}{${fence.length},}[ \\t]*\\n?$`).test(raw)) return false;
			return drawingSlot(language, text) + "\n";
		},
		image({ href, text }) {
			const src = unescapeHtml(href);
			if (/^data:image\/(?:png|jpeg|gif|webp|svg\+xml)[;,]/i.test(src)) {
				return drawingSlot("html", `<img src="${escapeHtml(src)}" alt="${escapeHtml(unescapeHtml(text))}">`, true);
			}
			return escapeHtml(unescapeHtml(text));
		},
	},
});
md.use(mathExtension, { extensions: [...richExtensions, rawDrawingBlock, rawDrawingInline] }, richRenderers);

export function renderProseMarkdown(text: string): string {
	return renderMarkdown(text, prose);
}

function renderMarkdown(text: string, parser = md): string {
	try {
		return parser.parse(text, { async: false });
	} catch {
		return escapeHtml(text);
	}
}

interface MarkdownProps {
	text: string;
}

interface SettledMarkdownProps extends MarkdownProps {
	replySlots?: ReplySlots;
	/** Ordinary prose has no access to reply drawing or file preview slots. */
	proseOnly?: boolean;
}

export const Markdown = memo(function Markdown(props: SettledMarkdownProps): ReactNode {
	return <MarkdownDocument {...props} />;
});

/**
 * Rendered leading blocks of a streaming text: `source` is the (tab-expanded)
 * text they cover, ending on a stable block boundary, and `html` their markup.
 */
export interface FrozenMarkdownPrefix {
	readonly source: string;
	readonly html: string;
}

const NO_PREFIX: FrozenMarkdownPrefix = { source: "", html: "" };

/**
 * An own-line display-math opener. A closer appended later turns the text from
 * it on into one block across blank lines, so nothing at or past it freezes.
 */
const MATH_OPENER_LINE = /^ {0,3}(?:\$\$|\\\[)[ \t]*$/m;
/** The HTML details opener can have attributes that continue on another line. */
const PARTIAL_DETAILS_OPENER = /^ {0,3}<details(?=[ \t]|$)[^>\n]*$/im;
/** A whitespace-only line from the sticky offset, capturing its terminator ("\n", or "" at end of text). */
const WHITESPACE_LINE = /[^\S\n]*(\n|$)/y;

/**
 * Number of leading `tokens` (lexed from `src`) that end on a stable block
 * boundary: a blank-line break that no append to `src` can move, so that
 * `lex(src) = lex(head) ++ lex(tail)` for the current text and every
 * append-only extension of it. 0 when there is none.
 */
function stableTokenCount(src: string, tokens: readonly Token[]): { count: number; end: number } {
	let pos = 0;
	let count = 0;
	let end = 0;
	let previousBlock: Token | undefined;
	for (let i = 0; i < tokens.length; i++) {
		const token = tokens[i]!;
		const raw = token.raw;
		const tokenEnd = pos + raw.length;
		const bounded = token.type === "code" || token.type === "math" || (isDirective(token) && token.closed);
		if (!bounded && (MATH_OPENER_LINE.test(raw) || PARTIAL_DETAILS_OPENER.test(raw))) break;
		if (token.type !== "space") previousBlock = token;
		// The break must be followed by real block content: at end of text the
		// next line is unknown; a leading space or newline, or a line of other
		// whitespace, joins the blank run in front of the cut. A partial `:::`
		// opener can still join an implicit tabs/columns/cards group.
		if (raw.endsWith("\n\n") && tokenEnd < src.length) {
			const next = src.charCodeAt(tokenEnd);
			WHITESPACE_LINE.lastIndex = tokenEnd;
			if (
				next !== 0x20 &&
				next !== 0x0a &&
				WHITESPACE_LINE.exec(src) === null &&
				(previousBlock?.type !== "list" || !listMayContinueAt(src, tokenEnd, previousBlock.raw)) &&
				!(isDirective(previousBlock) && previousBlock.implicit && next === 0x3a && !src.includes("\n", tokenEnd))
			) {
				count = i + 1;
				end = tokenEnd;
			}
		}
		pos = tokenEnd;
	}
	return { count, end };
}

/**
 * Renders streaming Markdown `text`, reusing `prefix` (the result of the
 * previous call for an earlier version of the text) when `text` extends it.
 * Only the text after the prefix is lexed and parsed; blocks of it that end on
 * a stable boundary join the returned prefix. The markup equals
 * `md.parse(text)` byte for byte: anything the split cannot reproduce exactly
 * (reference definitions, carriage returns) renders the whole text instead.
 */
export function renderStreamingMarkdown(
	text: string,
	prefix: FrozenMarkdownPrefix,
): { html: string; prefix: FrozenMarkdownPrefix } {
	// `\r` rewrites line structure under marked's normalization; bail out.
	if (text.includes("\r")) return { html: renderMarkdown(text), prefix: NO_PREFIX };
	// Tabs expand to four spaces (as marked's own normalization does), so token
	// raws tile `src` exactly.
	const src = text.includes("\t") ? text.replaceAll("\t", "    ") : text;
	const base = src.length > prefix.source.length && src.startsWith(prefix.source) ? prefix : NO_PREFIX;
	const rest = base.source.length === 0 ? src : src.slice(base.source.length);
	try {
		const tokens = md.lexer(rest);
		// A reference definition resolves links anywhere, including the frozen
		// prefix, which was lexed without it; with no prefix, `tokens` already
		// lexed the whole text with its definitions.
		for (const _label in tokens.links) {
			return { html: base === NO_PREFIX ? md.parser(tokens) : renderMarkdown(text), prefix: NO_PREFIX };
		}
		const { count, end } = stableTokenCount(rest, tokens);
		if (count === 0) return { html: base.html + md.parser(tokens), prefix: base };
		const frozen: FrozenMarkdownPrefix = {
			source: src.slice(0, base.source.length + end),
			html: base.html + md.parser(tokens.slice(0, count)),
		};
		return { html: frozen.html + md.parser(tokens.slice(count)), prefix: frozen };
	} catch {
		return { html: renderMarkdown(text), prefix: NO_PREFIX };
	}
}

/**
 * {@link Markdown} for a block that is still streaming: settled leading
 * blocks are rendered once and reused, so each token re-parses only the open
 * tail instead of the whole growing block. Output is identical to
 * {@link Markdown} for the same text.
 */
export const StreamingMarkdown = memo(function StreamingMarkdown(props: MarkdownProps): ReactNode {
	return <MarkdownDocument {...props} streaming />;
});

function MarkdownDocument({ text, replySlots, proseOnly, streaming }: SettledMarkdownProps & { streaming?: boolean }): ReactNode {
	const root = useRef<HTMLDivElement>(null);
	const id = useId();
	const prefixRef = useRef<{ text: string; prefix: FrozenMarkdownPrefix } | null>(null);
	const [mathLoaded, setMathLoaded] = useState(0);
	const [previews, setPreviews] = useState<{
		drawings: { slot: HTMLElement; source: string }[];
		images: MountedReplySlot[];
	}>({ drawings: [], images: [] });
	const { html, needsMath, prefix } = useMemo(() => {
		takeMathPending();
		const prior = prefixRef.current;
		const rendered = streaming
			? renderStreamingMarkdown(text, prior && text.startsWith(prior.text) ? prior.prefix : NO_PREFIX)
			: { html: proseOnly ? renderProseMarkdown(text) : renderMarkdown(text), prefix: NO_PREFIX };
		const needsMath = takeMathPending();
		// Do not freeze fallback math markup while the typesetter is loading.
		const prefix = needsMath ? NO_PREFIX : rendered.prefix;
		return { html: rendered.html, needsMath, prefix };
	}, [text, streaming, proseOnly, mathLoaded]);
	useEffect(() => {
		if (!needsMath) return;
		let live = true;
		void loadKatex().then(() => {
			if (live) setMathLoaded(n => n + 1);
		});
		return () => {
			live = false;
		};
	}, [needsMath]);
	useLayoutEffect(() => {
		if (streaming) prefixRef.current = { text, prefix };
	}, [streaming, text, prefix]);
	useLayoutEffect(() => {
		// Snapshot the native controls before replacing their generated markup.
		if (!root.current) return;
		setRichHtml(root.current, html, id);
		const drawings = !proseOnly && html.includes(" data-drawing=")
			? Array.from(root.current.querySelectorAll<HTMLElement>("[data-drawing]"), slot => {
				const source = slot.textContent ?? "";
				slot.replaceChildren();
				return { slot, source };
			})
			: [];
		const images = replySlots ? mountReplySlots(root.current, replySlots) : [];
		setPreviews(previous => drawings.length || images.length || previous.drawings.length || previous.images.length
			? { drawings, images } : previous);
	}, [html, id, proseOnly, replySlots]);
	return (
		<div
			className="tr-md"
			ref={root}
			onClick={event => { activateRichTab(event.currentTarget, event.target); }}
			onKeyDown={event => {
				if (activateRichTab(event.currentTarget, event.target, event.key)) event.preventDefault();
			}}
		>
			{previews.drawings.map(({ slot, source }, index) =>
				createPortal(<DrawingPreview language={slot.dataset["drawing"]!} source={source} replySlots={replySlots} />, slot, `drawing${index}`),
			)}
			{replySlots && previews.images.map(({ slot, index }) =>
				createPortal(replySlots.render(index), slot, `image${index}`),
			)}
		</div>
	);
}
