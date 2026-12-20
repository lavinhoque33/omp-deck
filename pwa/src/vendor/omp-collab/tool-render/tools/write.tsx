// Vendored from oh-my-pi packages/collab-web/src/tool-render/tools/write.tsx @ 1ff12a7873c8d2eda8bb4447dd9df4dbd10377ce (MIT, see pwa/THIRD_PARTY_LICENSES).
// Local change: internal-URL targets (`agent://id?progress`, `out://`, `local://…`) render as their recipient
// plus soft-wrapped text; plain text and markdown files soft-wrap too, only code scrolls inside its block.
/** `write` — file create/overwrite: content preview plus write confirmation. */
import type { ReactNode } from "react";
import { InlineProse } from "../../../../app/ui/Prose";
import { AgentFacts } from "../../../../app/transcript/AgentFacts";
import { Badge, Badges, InvalidArg, Note, Output, PathText, ResultText } from "../parts";
import type { ToolRenderer, ToolRenderProps } from "../types";
import { detailsRecord, isProseLang, isRecord, languageFromPath, normalizeWs, str, truncate } from "../util";

/** Subset of the write tool's `details` payload the web renderer surfaces. */
interface WriteDiagnostics {
	server?: string;
	messages: string[];
	summary: string | null;
	errored: boolean;
}

function diagnosticsOf(details: Record<string, unknown> | null): WriteDiagnostics | null {
	if (!details || !isRecord(details.diagnostics)) return null;
	const d = details.diagnostics;
	const messages: string[] = [];
	if (Array.isArray(d.messages)) {
		for (const m of d.messages) if (typeof m === "string") messages.push(m);
	}
	const summary = str(d.summary);
	if (messages.length === 0 && !summary) return null;
	return { server: str(d.server) ?? undefined, messages, summary, errored: d.errored === true };
}

/** Where a write goes: a file on disk, or an omp internal URL (`scheme://rest?flags`). */
interface Target {
	/** Path or URL without its query. */
	path: string;
	/** Lowercased URL scheme; null for a plain file path. */
	scheme: string | null;
	/** Query parameters as written (`progress`, `k=v`). */
	flags: string[];
	/** Recipient of a message write (`agent://<id>`, `out://`); null when the target stores content. */
	recipient: string | null;
	/** highlight.js language of the stored content. */
	lang: string | null;
}

const URL_RE = /^([a-z][a-z0-9+.-]*):\/\/([^?#]*)(?:\?([^#]*))?/i;

function targetOf(path: string): Target {
	const m = URL_RE.exec(path);
	if (!m) return { path, scheme: null, flags: [], recipient: null, lang: languageFromPath(path) };
	const scheme = m[1]!.toLowerCase();
	const rest = m[2]!;
	let recipient: string | null = null;
	if (scheme === "agent") recipient = rest || "agent";
	else if (scheme === "out") recipient = "user";
	return {
		path: `${scheme}://${rest}`,
		scheme,
		flags: m[3] ? m[3].split("&").filter(flag => flag !== "") : [],
		recipient,
		lang: recipient === null ? languageFromPath(rest) : null,
	};
}

function Summary({ args }: ToolRenderProps): ReactNode {
	const path = str(args.file_path ?? args.path);
	const content = str(args.content);
	if (path === null) return <InvalidArg what="path" />;
	const target = targetOf(path);
	const lines = content ? content.split("\n").length : 0;
	return (
		<>
			{target.recipient !== null ? (
				<Badge tone="accent">→ {target.recipient}</Badge>
			) : (
				<PathText path={target.path} />
			)}
			{target.flags.map(flag => (
				<span key={flag}>
					{" "}
					<Badge>{flag}</Badge>
				</span>
			))}
			{target.scheme === "agent" && <AgentFacts id={target.recipient} />}
			{target.recipient !== null
				? content && (
						<>
							{" "}
							<span className="tv-muted"><InlineProse text={truncate(normalizeWs(content), 96)} /></span>
						</>
					)
				: lines > 1 && (
						<>
							{" "}
							<Badge>{lines} lines</Badge>
						</>
					)}
		</>
	);
}

function Body({ args, argsComplete, result }: ToolRenderProps): ReactNode {
	const path = str(args.file_path ?? args.path);
	const content = str(args.content);
	const target = path === null ? null : targetOf(path);
	const details = detailsRecord(result);
	const diagnostics = diagnosticsOf(details);
	const lang = target?.lang ?? null;
	return (
		<>
			<Badges
				items={[
					target?.recipient != null && `to ${target.recipient}`,
					...(target?.flags ?? []),
					details?.madeExecutable === true && <Badge tone="ok">made executable</Badge>,
					diagnostics?.summary && (
						<Badge tone={diagnostics.errored ? "err" : "warn"}>
							{diagnostics.server ? `${diagnostics.server}: ` : ""}
							{diagnostics.summary}
						</Badge>
					),
				]}
			/>
			{content === null ? (
				<Note tone="err">
					<InvalidArg what="content" /> — expected string
				</Note>
			) : target?.recipient != null ? (
				content && <Output text={content} maxLines={24} title="message" format={argsComplete === false ? undefined : "prose"} />
			) : (
				content && (
					<Output text={content} lang={lang} variant={isProseLang(lang) ? "plain" : "code"} maxLines={12}
						format={argsComplete !== false && lang === "markdown" && target?.flags.length === 0 ? "document" : undefined} />
				)
			)}
			<ResultText result={result} maxLines={4} />
			{diagnostics && diagnostics.messages.length > 0 && (
				<Output
					text={diagnostics.messages.join("\n")}
					title="diagnostics"
					error={diagnostics.errored}
					maxLines={8}
				/>
			)}
		</>
	);
}

export const writeRenderer: ToolRenderer = { Summary, Body };
