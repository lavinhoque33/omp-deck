// Vendored from oh-my-pi packages/collab-web/src/tool-render/generic.tsx @ 1ff12a7873c8d2eda8bb4447dd9df4dbd10377ce (MIT, see pwa/THIRD_PARTY_LICENSES).
/** Fallback renderer for tools without a dedicated view. */
import type { ReactNode } from "react";
import { Kv, KvGrid, Output, ResultImages, ResultText } from "./parts";
import type { ToolRenderer, ToolRenderProps } from "./types";
import { argsDigest } from "./util";

function Summary({ args }: ToolRenderProps): ReactNode {
	return <span>{argsDigest(args)}</span>;
}

/** Strings up to this length without a newline sit in the key/value grid. */
const INLINE_MAX = 48;

function jsonText(value: unknown): string {
	try {
		return JSON.stringify(value, null, 2) ?? String(value);
	} catch {
		return String(value);
	}
}

/**
 * Arguments as fields, never one JSON blob: short scalars in a key/value grid,
 * long strings as soft-wrapped text with their real line breaks, nested values
 * as soft-wrapped JSON. Nothing scrolls sideways on a phone.
 */
function ArgFields({ args }: { args: Record<string, unknown> }): ReactNode {
	const inline: ReactNode[] = [];
	const blocks: ReactNode[] = [];
	for (const [key, value] of Object.entries(args)) {
		if (value === undefined) continue;
		if (typeof value === "string") {
			if (value.length <= INLINE_MAX && !value.includes("\n")) {
				inline.push(
					<Kv key={key} k={key}>
						{value}
					</Kv>,
				);
			} else {
				blocks.push(<Output key={key} text={value} maxLines={12} title={key} />);
			}
		} else if (value === null || typeof value !== "object") {
			inline.push(
				<Kv key={key} k={key}>
					{String(value)}
				</Kv>,
			);
		} else {
			blocks.push(<Output key={key} text={jsonText(value)} lang="json" maxLines={12} title={key} />);
		}
	}
	if (inline.length === 0 && blocks.length === 0) return null;
	return (
		<div className="tv-out tv-args">
			<div className="tv-out-title">args</div>
			{inline.length > 0 && <KvGrid>{inline}</KvGrid>}
			{blocks}
		</div>
	);
}

function Body({ args, result }: ToolRenderProps): ReactNode {
	return (
		<>
			<ArgFields args={args} />
			<ResultImages result={result} />
			<ResultText result={result} maxLines={10} />
		</>
	);
}

export const genericRenderer: ToolRenderer = { Summary, Body };
