// Vendored from oh-my-pi packages/collab-web/src/tool-render/tools/memory-retain.tsx @ 1ff12a7873c8d2eda8bb4447dd9df4dbd10377ce (MIT, see pwa/THIRD_PARTY_LICENSES).
/** `retain` — store facts in long-term memory (one bullet per stored item). */
import type { ReactNode } from "react";
import { Prose } from "../../../../app/ui/Prose";
import { Badge, InvalidArg, ResultText, Row } from "../parts";
import type { ToolRenderer, ToolRenderProps } from "../types";
import { detailsRecord, isRecord, normalizeWs, num, resultTextOf, str, truncate } from "../util";

interface RetainItem {
	content: string;
	context: string | null;
}

/** Narrow `args.items`; null = present but malformed, [] = absent/empty. */
function retainItems(args: Record<string, unknown>): RetainItem[] | null {
	const raw = args.items;
	if (raw === undefined) return [];
	if (!Array.isArray(raw)) return null;
	const items: RetainItem[] = [];
	for (const entry of raw) {
		if (!isRecord(entry)) continue;
		const content = str(entry.content);
		if (!content?.trim()) continue;
		items.push({ content, context: str(entry.context) });
	}
	return items;
}

function Summary({ args, result }: ToolRenderProps): ReactNode {
	const items = retainItems(args);
	if (items === null) return <InvalidArg what="items" />;
	const count = num(detailsRecord(result)?.count) ?? items.length;
	const first = items[0] ? truncate(normalizeWs(items[0].content), 80) : "";
	return (
		<>
			<Badge tone="accent">{count === 1 ? "1 memory" : `${count} memories`}</Badge>
			{first && <span className="tv-trunc">{first}</span>}
		</>
	);
}

function Body({ args, result }: ToolRenderProps): ReactNode {
	const items = retainItems(args);
	const count = num(detailsRecord(result)?.count);
	// The tool's own "N memories stored/queued." line; trailing period dropped
	// so it reads as a status chip.
	let confirmation: string | null = null;
	if (result && result.isError !== true) {
		const text = resultTextOf(result).trim().replace(/\.$/, "");
		confirmation = text || (count !== null ? `${count === 1 ? "1 memory" : `${count} memories`} retained` : null);
	}
	return (
		<>
			{items === null ? (
				<InvalidArg what="items" />
			) : (
				items.length > 0 && (
					<div className="tv-list">
						{items.map((item, i) => (
							<Row key={i}>
								<Prose text={item.content} />
								{item.context && <div className="tv-faint"><Prose text={item.context} /></div>}
							</Row>
						))}
					</div>
				)
			)}
			{confirmation ? (
				<div>
					<Badge tone="ok">{confirmation}</Badge>
				</div>
			) : (
				<ResultText result={result} maxLines={6} />
			)}
		</>
	);
}

export const retainRenderer: ToolRenderer = { Summary, Body };
