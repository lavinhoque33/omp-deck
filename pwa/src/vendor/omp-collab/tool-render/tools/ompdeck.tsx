// OmpDeck's own renderers (not vendored): the `ompdeck_*` tools OmpDeck's live-control extension gives
// the main agent (crates/deck-core/assets/ompdeck-ctl.ts). The card says who a call goes to and shows
// prompts, messages, and replies as prose while keeping operation metadata literal.
import type { ReactNode } from "react";
import { fanOutReplies, forwardedReply } from "../../../../app/transcript/prose";
import { InlineProse } from "../../../../app/ui/Prose";
import { Badge, Kv, KvGrid, Output, PathText, ResultText, Row, type Tone } from "../parts";
import type { ToolRenderer, ToolRenderProps } from "../types";
import { isRecord, normalizeWs, num, resultTextOf, shortenPath, str, truncate } from "../util";

function snippet(text: string | null, max = 96, prose = true): ReactNode {
	if (!text) return null;
	const label = truncate(normalizeWs(text), max);
	return <span className="tv-muted">{prose ? <InlineProse text={label} /> : label}</span>;
}

/** The session a call addresses: a handle from open_session/fan_out or a ref from sessions. */
function Target({ args }: { args: Record<string, unknown> }): ReactNode {
	const session = str(args.session);
	return session ? <Badge tone="accent">→ {session}</Badge> : null;
}

/** Inline pieces with a space between them (summaries are one line). */
function Inline({ items }: { items: ReadonlyArray<ReactNode> }): ReactNode {
	const visible = items.filter(item => item != null && item !== false && item !== "");
	return (
		<span>
			{visible.map((item, i) => (
				<span key={i}>
					{i > 0 && " "}
					{item}
				</span>
			))}
		</span>
	);
}

function Message({ text, title, complete }: { text: string | null; title: string; complete: boolean | undefined }): ReactNode {
	return text ? <Output text={text} maxLines={24} title={title} format={complete === false ? undefined : "prose"} /> : null;
}

function seconds(value: unknown): string | null {
	const n = num(value);
	return n === null ? null : `${n}s`;
}

const MODE_LABEL: Record<string, string> = { send: "send", follow_up: "follow-up", steer: "steer" };

function mode(args: Record<string, unknown>): { label: string; tone: Tone | undefined } {
	const raw = str(args.mode) ?? "send";
	return { label: MODE_LABEL[raw] ?? raw, tone: raw === "steer" ? "warn" : undefined };
}

// ---- message_session / send_prompt ----

const messageSessionRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => (
		<Inline items={[<Target args={args} />, args.wake === false && <Badge>no wake</Badge>, snippet(str(args.text))]} />
	),
	Body: ({ args, argsComplete, result }: ToolRenderProps) => (
		<>
			<KvGrid>
				<Kv k="to">{str(args.session)}</Kv>
				<Kv k="wake">{args.wake === false ? "no, delivered with its next turn" : null}</Kv>
			</KvGrid>
			<Message text={str(args.text)} title="message" complete={argsComplete} />
			<ResultText result={result} />
		</>
	),
};

const sendPromptRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => {
		const m = mode(args);
		return <Inline items={[<Badge tone={m.tone}>{m.label}</Badge>, <Target args={args} />, snippet(str(args.prompt))]} />;
	},
	Body: ({ args, argsComplete, result }: ToolRenderProps) => (
		<>
			<KvGrid>
				<Kv k="to">{str(args.session)}</Kv>
				<Kv k="mode">{mode(args).label}</Kv>
			</KvGrid>
			<Message text={str(args.prompt)} title="prompt" complete={argsComplete} />
			<ResultText result={result} />
		</>
	),
};

// ---- open_session / fan_out ----

function worktreeOf(args: Record<string, unknown>): { branch: string | null; base: string | null } | null {
	const wt = args.worktree;
	return isRecord(wt) ? { branch: str(wt.branch), base: str(wt.base) } : null;
}

const openSessionRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => {
		const wt = worktreeOf(args);
		const placement = str(args.placement);
		return (
			<Inline
				items={[
					wt && <Badge tone="accent">{wt.branch ? `⎇ ${wt.branch}` : "worktree"}</Badge>,
					placement && placement !== "tab" && <Badge>{placement.replace("_", " ")}</Badge>,
					snippet(str(args.title) ?? str(args.prompt)),
				]}
			/>
		);
	},
	Body: ({ args, argsComplete, result }: ToolRenderProps) => {
		const wt = worktreeOf(args);
		const cwd = str(args.cwd);
		return (
			<>
				<KvGrid>
					<Kv k="title">{str(args.title)}</Kv>
					<Kv k="cwd">{cwd && shortenPath(cwd)}</Kv>
					<Kv k="model">{str(args.model)}</Kv>
					<Kv k="worktree">{wt && (wt.branch ?? "new branch")}</Kv>
					<Kv k="base">{wt?.base}</Kv>
					<Kv k="placement">{str(args.placement)?.replace("_", " ")}</Kv>
					<Kv k="questions">{args.forward_questions === false ? "not forwarded" : null}</Kv>
				</KvGrid>
				<Message text={str(args.prompt)} title="prompt" complete={argsComplete} />
				<ResultText result={result} />
			</>
		);
	},
};

function prerequisites(after: unknown): ReactNode {
	if (!Array.isArray(after)) return null;
	const tasks = after.filter(n => Number.isInteger(n) && n >= 1 && n <= 8);
	return tasks.length ? <Badge tone="accent">after #{tasks.join(", #")}</Badge> : null;
}

const fanOutRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => {
		const tasks = Array.isArray(args.tasks) ? args.tasks.filter(isRecord) : [];
		const titles = tasks.map(t => str(t.title) ?? str(t.branch)).filter((t): t is string => t !== null);
		return (
			<Inline
				items={[
					<Badge tone="accent">{tasks.length === 1 ? "1 session" : `${tasks.length} sessions`}</Badge>,
					args.worktree === false && <Badge>no worktrees</Badge>,
					snippet(titles.length > 0 ? titles.join(", ") : str(tasks[0]?.prompt)),
				]}
			/>
		);
	},
	Body: ({ args, argsComplete, result }: ToolRenderProps) => {
		const cwd = str(args.cwd);
		const tasks = Array.isArray(args.tasks) ? args.tasks.filter(isRecord) : [];
		return (
			<>
				<KvGrid>
					<Kv k="cwd">{cwd && shortenPath(cwd)}</Kv>
					<Kv k="base">{str(args.base)}</Kv>
					<Kv k="worktrees">{args.worktree === false ? "no" : null}</Kv>
					<Kv k="first turn">{seconds(args.timeout_seconds) && `at most ${seconds(args.timeout_seconds)}`}</Kv>
					<Kv k="questions">{args.forward_questions === false ? "not forwarded" : null}</Kv>
				</KvGrid>
				<div className="tv-list">
					{tasks.map((t, i) => (
						<div key={i}>
							<Row k={<Badge tone="accent">{`#${i + 1}`}</Badge>}>
								<Inline
									items={[
										str(t.title),
										prerequisites(t.after),
										str(t.branch) && <Badge>⎇ {str(t.branch)}</Badge>,
										str(t.model) && <Badge>{str(t.model)}</Badge>,
									]}
								/>
							</Row>
							<Message text={str(t.prompt)} title="prompt" complete={argsComplete} />
						</div>
					))}
				</div>
				<FanOutResult result={result} />
			</>
		);
	},
};

// ---- wait_session / watch_session / finish_worktree ----

function FanOutResult({ result }: Pick<ToolRenderProps, "result">): ReactNode {
	const replies = result?.isError || result?.truncated ? [] : fanOutReplies(resultTextOf(result));
	if (!replies.length) return <ResultText result={result} maxLines={24} />;
	return replies.map(({ header, body, prose }, index) => (
		<div key={index}>
			<Output text={header} />
			{body && <Output text={body} maxLines={24} format={prose ? "prose" : undefined} />}
		</div>
	));
}

/** Waiting/watching return a literal status envelope around the agent's last reply. */
function ReplyBody({ result }: ToolRenderProps): ReactNode {
	const reply = result?.isError || result?.truncated ? null : forwardedReply(resultTextOf(result));
	if (!reply) return <RawBody result={result} />;
	return (
		<>
			<Output text={reply.header} />
			<Output text={reply.body} maxLines={24} format="prose" />
		</>
	);
}

function RawBody({ result }: Pick<ToolRenderProps, "result">): ReactNode {
	return <ResultText result={result} maxLines={24} />;
}

const waitSessionRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => (
		<Inline
			items={[
				<Target args={args} />,
				args.background === true && <Badge>background</Badge>,
				seconds(args.timeout_seconds) && <Badge>{seconds(args.timeout_seconds)}</Badge>,
			]}
		/>
	),
	Body: ReplyBody,
};

const watchSessionRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => (
		<Inline
			items={[
				<Target args={args} />,
				args.next === true && <Badge>next turn</Badge>,
				args.background === true && <Badge>background</Badge>,
				seconds(args.timeout_seconds) && <Badge>{seconds(args.timeout_seconds)}</Badge>,
			]}
		/>
	),
	Body: ReplyBody,
};

const childWorktreeRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => <Target args={args} />,
	Body: RawBody,
};

// ---- answer_question ----

function strings(value: unknown): string[] {
	return Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : [];
}

/** One-line answer digest for the summary. */
function answerDigest(args: Record<string, unknown>): string | null {
	if (args.decline === true) return "decline";
	const decision = str(args.decision);
	if (decision) return decision === "once" ? "approve once" : decision;
	if (typeof args.yes === "boolean") return args.yes ? "yes" : "no";
	const choice = str(args.choice);
	if (choice) return choice;
	const choices = strings(args.choices);
	if (choices.length > 0) return choices.join(", ");
	const text = str(args.text);
	if (text) return text;
	const fields = Array.isArray(args.fields) ? args.fields.length : 0;
	const cards = Array.isArray(args.cards) ? args.cards.length : 0;
	if (fields > 0 || cards > 0) {
		return [fields > 0 && `${fields} fields`, cards > 0 && `${cards} cards`].filter(Boolean).join(", ");
	}
	return null;
}

const answerQuestionRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => (
		<Inline items={[<Target args={args} />, snippet(answerDigest(args), 72, false)]} />
	),
	Body: ({ args, result }: ToolRenderProps) => {
		const fields = Array.isArray(args.fields) ? args.fields : [];
		const cards = Array.isArray(args.cards) ? args.cards : [];
		const decision = str(args.decision);
		const answer = str(args.text);
		return (
			<>
				<KvGrid>
					<Kv k="to">{str(args.session)}</Kv>
					<Kv k="question">{str(args.question)}</Kv>
					<Kv k="answer">{args.decline === true ? "declined" : null}</Kv>
					<Kv k="decision">{decision === "once" ? "approve once" : decision}</Kv>
					<Kv k="confirm">{typeof args.yes === "boolean" ? (args.yes ? "yes" : "no") : null}</Kv>
					<Kv k="choice">{str(args.choice)}</Kv>
					<Kv k="choices">{strings(args.choices).join(", ")}</Kv>
					<Kv k="cards">{cards.map(c => (c === true ? "yes" : c === false ? "no" : "skip")).join(", ")}</Kv>
				</KvGrid>
				{answer && <Output text={answer} title="text" maxLines={24} />}
				{fields.length > 0 && (
					<div className="tv-list">
						{fields.map((f, i) => {
							const field = isRecord(f) ? f : {};
							const choices = strings(field.choices);
							const text = str(field.text);
							return (
								<Row key={i} k={<Badge>{`#${i + 1}`}</Badge>}>
									{choices.length > 0 && choices.join(", ")}
									{choices.length > 0 && text && " · "}
									{text}
								</Row>
							);
						})}
					</div>
				)}
				<ResultText result={result} />
			</>
		);
	},
};

// ---- report / notify ----

const REPORT_TONE: Record<string, Tone> = { progress: "accent", blocked: "warn", done: "ok" };

const reportRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => {
		const kind = str(args.kind) ?? "progress";
		return <Inline items={[<Badge tone={REPORT_TONE[kind]}>{kind}</Badge>, snippet(str(args.text))]} />;
	},
	Body: ({ args, argsComplete, result }: ToolRenderProps) => (
		<>
			<Message text={str(args.text)} title="report" complete={argsComplete} />
			<ResultText result={result} />
		</>
	),
};

const NOTIFY_TONE: Record<string, Tone> = { success: "ok", warning: "warn", error: "err" };

const notifyRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => {
		const level = str(args.level);
		return (
			<Inline items={[level && level !== "info" && <Badge tone={NOTIFY_TONE[level]}>{level}</Badge>, snippet(str(args.title))]} />
		);
	},
	Body: ({ args, argsComplete, result }: ToolRenderProps) => {
		const body = str(args.body);
		return (
			<>
				<KvGrid>
					<Kv k="title">{str(args.title)}</Kv>
				</KvGrid>
				{body && <Output text={body} title="body" maxLines={24}
					format={args.level === "error" || argsComplete === false ? undefined : "prose"} />}
				<ResultText result={result} />
			</>
		);
	},
};

// ---- request_review / show_changes / sessions ----

const requestReviewRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => {
		const paths = strings(args.paths);
		return (
			<Inline
				items={[
					paths.length > 0 && <Badge>{paths.length === 1 ? "1 path" : `${paths.length} paths`}</Badge>,
					snippet(str(args.summary)),
				]}
			/>
		);
	},
	Body: ({ args, argsComplete, result }: ToolRenderProps) => {
		const paths = strings(args.paths);
		return (
			<>
				<Message text={str(args.summary)} title="summary" complete={argsComplete} />
				{paths.length > 0 && (
					<div className="tv-list">
						{paths.map(path => (
							<Row key={path}>
								<PathText path={path} />
							</Row>
						))}
					</div>
				)}
				<ResultText result={result} maxLines={24} />
			</>
		);
	},
};

const followWorktreeRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => {
		const path = str(args.path);
		return path ? <PathText path={path} /> : <span className="tv-muted">own folder</span>;
	},
	Body: RawBody,
};

const showChangesRenderer: ToolRenderer = {
	Summary: ({ args }: ToolRenderProps) => {
		const path = str(args.path);
		return path ? <PathText path={path} /> : <span className="tv-muted">Changes panel</span>;
	},
	Body: RawBody,
};

const sessionsRenderer: ToolRenderer = {
	Summary: ({ result }: ToolRenderProps) => {
		const text = result && !result.isError ? resultTextOf(result).trim() : "";
		if (!text) return null;
		const rows = text.split("\n").length;
		return <Badge>{rows === 1 ? "1 session" : `${rows} sessions`}</Badge>;
	},
	Body: RawBody,
};

export const ompdeckRenderers: Record<string, ToolRenderer> = {
	ompdeck_open_session: openSessionRenderer,
	ompdeck_fan_out: fanOutRenderer,
	ompdeck_send_prompt: sendPromptRenderer,
	ompdeck_message_session: messageSessionRenderer,
	ompdeck_wait_session: waitSessionRenderer,
	ompdeck_watch_session: watchSessionRenderer,
	ompdeck_answer_question: answerQuestionRenderer,
	ompdeck_finish_worktree: childWorktreeRenderer,
	ompdeck_child_changes: childWorktreeRenderer,
	ompdeck_report: reportRenderer,
	ompdeck_notify: notifyRenderer,
	ompdeck_request_review: requestReviewRenderer,
	ompdeck_show_changes: showChangesRenderer,
	ompdeck_sessions: sessionsRenderer,
	ompdeck_follow_worktree: followWorktreeRenderer,
};
