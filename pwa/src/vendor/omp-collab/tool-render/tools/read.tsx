// Vendored from oh-my-pi packages/collab-web/src/tool-render/tools/read.tsx @ 1ff12a7873c8d2eda8bb4447dd9df4dbd10377ce (MIT, see pwa/THIRD_PARTY_LICENSES).
// Local change: plain-text and markdown reads soft-wrap (`ResultText` default) instead of scrolling sideways.
/** `read` — file/URL/archive reads: path + selector summary, highlighted content, image thumbnails. */
import type { ReactNode } from "react";
import { splitReadPath } from "../../../../app/transcript/prose";
import { AgentFacts } from "../../../../app/transcript/AgentFacts";
import { Badge, Badges, Kv, KvGrid, PathText, ResultImages, ResultText } from "../parts";
import type { ToolRenderer, ToolRenderProps } from "../types";
import { detailsRecord, isRecord, languageFromPath, num, shortenPath, str } from "../util";

/** Fields of `ReadToolDetails` the web view surfaces (untrusted wire JSON). */
interface ReadDetails {
	resolvedPath: string | null;
	suffixTo: string | null;
	suffixFrom: string | null;
	elidedSpans: number | null;
	conflictCount: number | null;
	truncated: boolean;
}

function readDetails(details: Record<string, unknown> | null): ReadDetails {
	const suffix = details && isRecord(details.suffixResolution) ? details.suffixResolution : null;
	const summary = details && isRecord(details.summary) ? details.summary : null;
	return {
		resolvedPath: details ? str(details.resolvedPath) : null,
		suffixTo: suffix ? str(suffix.to) : null,
		suffixFrom: suffix ? str(suffix.from) : null,
		elidedSpans: summary ? num(summary.elidedSpans) : null,
		conflictCount: details ? num(details.conflictCount) : null,
		truncated: details?.truncated === true || details?.truncation === true || isRecord(details?.truncation),
	};
}

interface ReadArgs {
	path: string;
	sel: string | null;
	from: number | null;
	to: number | null;
}

function readArgs(args: Record<string, unknown>): ReadArgs {
	const rawPath = str(args.path) ?? str(args.file_path) ?? "";
	const split = splitReadPath(rawPath);
	const sel = str(args.sel) ?? split.sel;
	const offset = num(args.offset);
	const limit = num(args.limit);
	const from = offset !== null || limit !== null ? (offset ?? 1) : null;
	const to = from !== null && limit !== null ? from + limit - 1 : null;
	return { path: split.path || rawPath, sel, from, to };
}

function Summary(props: ToolRenderProps): ReactNode {
	const { path, sel, from, to } = readArgs(props.args);
	const agent = /^agent:\/\/([^/?#]+)/i.exec(path)?.[1];
	return <><PathText path={path || "…"} from={from} to={to} sel={sel} />{agent && <AgentFacts id={agent} />}</>;
}

function Body({ args, argsComplete, result }: ToolRenderProps): ReactNode {
	const { path, sel, from } = readArgs(args);
	const d = readDetails(detailsRecord(result));
	const conflictBadge = d.conflictCount !== null && d.conflictCount > 0 && (
		<Badge tone="warn">
			{d.conflictCount} conflict{d.conflictCount === 1 ? "" : "s"}
		</Badge>
	);
	const elidedBadge = d.elidedSpans !== null && d.elidedSpans > 0 && (
		<Badge>
			{d.elidedSpans} elided span{d.elidedSpans === 1 ? "" : "s"}
		</Badge>
	);
	const truncatedBadge = (d.truncated || result?.truncated) && <Badge tone="warn">truncated</Badge>;
	const resolved = d.suffixTo ?? d.resolvedPath;
	const lang = languageFromPath(resolved ?? path);
	const document = argsComplete !== false && args.raw !== true && sel === null && from === null && !d.truncated
		&& (d.elidedSpans ?? 0) === 0 && (d.conflictCount ?? 0) === 0
		&& (lang === "markdown" || /^skill:\/\//i.test(path));
	return (
		<>
			{(resolved !== null || d.suffixFrom !== null) && (
				<KvGrid>
					{resolved !== null && (
						<Kv k="resolved">
							<PathText path={resolved} />
						</Kv>
					)}
					{d.suffixFrom !== null && <Kv k="corrected from">{shortenPath(d.suffixFrom)}</Kv>}
				</KvGrid>
			)}
			<Badges items={[conflictBadge, elidedBadge, truncatedBadge]} />
			<ResultImages result={result} />
			<ResultText result={result} maxLines={12} lang={lang} format={document ? "document" : undefined} />
		</>
	);
}

export const readRenderer: ToolRenderer = { Summary, Body };
