// ompdeck-ctl.ts — OmpDeck control extension (protocol v:1).
// Load with: omp -e <path>. Unix: env OMPDECK_CTL_DIR selects the socket dir (Bun.listen on <dir>/ctl.sock).
// Windows: env OMPDECK_CTL_PIPE is the full named-pipe name (node:net); OmpDeck computes it, it is never derived here.
// Inert when the variable of the OS is unset.
// Any failure (version drift of omp internals, I/O) degrades to "no socket" or an error reply; it never throws into omp.
import * as fs from "node:fs";
import * as crypto from "node:crypto";
import * as net from "node:net";
import * as path from "node:path";
import * as os from "node:os";
import { execFile } from "node:child_process";
import { Type } from "@sinclair/typebox";
import { VERSION, type ExtensionContext } from "@oh-my-pi/pi-coding-agent";
import type { AgentRef } from "@oh-my-pi/pi-coding-agent/registry/agent-registry";
import type { AgentSession } from "@oh-my-pi/pi-coding-agent/session/agent-session";
import type { readSessionHeaderId } from "@oh-my-pi/pi-coding-agent/session/session-loader";
import type { cfgWorktreeOnExit } from "@oh-my-pi/pi-coding-agent/task/settings";
import type { readPlanFile } from "@oh-my-pi/pi-coding-agent/plan-mode/plan-files";
import type { ImageContent } from "@oh-my-pi/pi-ai";
import type * as BrowserView from "./ompdeck-browser.ts";

// Replaced by install_extension. Keep the identity in this loaded module: the installed
// file may be replaced while this process is still serving the older build.
const EXTENSION_REVISION: string | undefined = undefined /* ompdeck-revision */;

type ToolName = "open_session" | "notify" | "show_changes" | "request_review" | "sessions" | "send_prompt" | "wait_session" | "answer_question" | "finish_worktree" | "report" | "fan_out" | "watch_session" | "message_session" | "follow_worktree" | "child_changes";
type ToolResult = { content: { type: "text"; text: string }[]; details?: Record<string, unknown>; isError?: boolean };
type OutgoingLine = { bytes: Buffer; offset: number };
type ClientWriter = { queue: OutgoingLine[]; bytes: number; closed: boolean; snapshot?: OutgoingLine };
interface ToolClient {
  data: { buf: string; snapshots: boolean; tools: boolean; writer: ClientWriter };
  write(bytes: Uint8Array): number | boolean;
  readonly writableLength?: number;
  destroy?(): void;
  terminate?(): void;
}

// Private composer surface used by omp 19's own navigate and clear-editor handlers.
type DraftComposer = {
  pendingImages: unknown[];
  richText(): readonly unknown[];
  clearDraft(options: { recall: boolean }): void;
  setDraft(text: string, images?: unknown[]): void;
  setRichText?(text: readonly unknown[], images: unknown[]): void;
};
type ComposerController = { ctx?: { session?: object; composer?: DraftComposer } };
// Mirror deck_remote::api::MAX_MOVED_TEXT: never clear a draft the phone cannot receive whole.
const MAX_MOVED_TEXT = 64 * 1024;
// ctl connections share one interactive composer and may dispatch concurrently.
let navigationInFlight = false;

// The standalone omp binary doesn't export atoms/format. Follow richTextToPlainCopy,
// never expandedText(): a secret is a reference, not its value, and a paste can
// itself contain atoms. Refuse unknown chips instead of returning a partial draft.
function draftText(part: any): string {
  if (typeof part === "string") return part;
  if (Array.isArray(part)) {
    let text = "";
    for (const child of part) text += draftText(child);
    return text;
  }
  switch (part.type) {
    case "md": return part.data;
    case "paste": return draftText(part.content);
    case "secret": return part.ephemeral || !part.id ? "" : `@s:${part.id}`;
    case "image": case "video": return "";
    case "skill": return `/skill:${part.name}`;
    case "model": return part.selector ? `^${part.selector}` : "";
    case "mention": return part.url;
    default: throw new Error("unknown editor chip");
  }
}

function withoutAttachmentMarkers(text: string, images: number): string {
  if (images === 0) return text;
  // omp up to 19.4.1 expands native chips into this text when submitting (`[Image #1] text`),
  // then collapses the markers back to chips on restore. Strip only markers backed by an
  // attachment in this prompt. Newer omp stores the attachments without a marker but keeps the
  // space after the leading chip: drop that one space too.
  return text.replace(/\[(?:Image|Video) #([1-9]\d*)(?:,[^\]\n]*)?\](?: attachment:\/\/\1(?!\d))? ?/g,
    (marker, index: string) => Number(index) <= images ? "" : marker).replace(/^ /, "");
}
const TOOL_NAMES: ToolName[] = ["open_session", "notify", "show_changes", "request_review", "sessions", "send_prompt", "wait_session", "answer_question", "finish_worktree", "report", "fan_out", "watch_session", "message_session", "follow_worktree", "child_changes"];
const toolProcess = globalThis as typeof globalThis & { __ompdeckTools?: string[] };
const toolResult = (text: string, isError = false, details?: Record<string, unknown>): ToolResult =>
  ({ content: [{ type: "text", text }], ...(isError ? { isError: true } : {}), ...(details ? { details } : {}) });
const object = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value);

// Byte caps are checked in execute, not just the model-facing schema (Unicode can use multiple bytes).
function toolArgError(name: ToolName, args: Record<string, unknown>): string | undefined {
  const bytes = (key: string, cap: number) => typeof args[key] === "string" && Buffer.byteLength(args[key]) > cap ? `${key} must be at most ${cap} bytes` : undefined;
  const chars = (key: string, cap: number, value: unknown = args[key]) => {
    if (typeof value !== "string") return undefined;
    let count = 0;
    for (const _char of value) if (++count > cap) return `${key} must be at most ${cap} characters`;
    return undefined;
  };
  if (name === "open_session" || name === "fan_out") {
    if (args.forward_questions !== undefined && typeof args.forward_questions !== "boolean") return "forward_questions must be a boolean";
    if (typeof args.cwd === "string") {
      if (!path.isAbsolute(args.cwd)) return "cwd must be an absolute directory";
      try { if (!fs.statSync(args.cwd).isDirectory()) return "cwd must be an absolute directory"; }
      catch { return "cwd must be an existing absolute directory"; }
    }
  }
  if (name === "open_session") {
    const error = bytes("prompt", 16 * 1024) ?? chars("title", 80);
    if (error) return error;
    if (args.worktree !== undefined) {
      if (!object(args.worktree)) return "worktree must be an object";
      for (const key of ["branch", "base"]) {
        const value = args.worktree[key];
        if (value !== undefined && typeof value !== "string") return `worktree.${key} must be a string`;
        const error = chars(`worktree.${key}`, 200, value);
        if (error) return error;
      }
    }
  }
  if (name === "fan_out") {
    if (!Array.isArray(args.tasks) || args.tasks.length < 1 || args.tasks.length > 8) return "tasks must contain 1 to 8 tasks";
    if (args.worktree !== undefined && typeof args.worktree !== "boolean") return "worktree must be a boolean";
    if (args.timeout_seconds !== undefined && (typeof args.timeout_seconds !== "number" || !Number.isInteger(args.timeout_seconds) || args.timeout_seconds < 1 || args.timeout_seconds > 86400)) return "timeout_seconds must be an integer from 1 to 86400";
    const baseError = chars("base", 200);
    if (baseError) return baseError;
    const count = args.tasks.length;
    for (const [i, task] of args.tasks.entries()) {
      if (!object(task) || typeof task.prompt !== "string" || Buffer.byteLength(task.prompt) < 1 || Buffer.byteLength(task.prompt) > 16384) return "each task prompt must contain 1 to 16384 bytes";
      const error = chars("task title", 80, task.title) ?? chars("task branch", 200, task.branch);
      if (error) return error;
      if (task.after !== undefined && (!Array.isArray(task.after) || task.after.length > count ||
          !task.after.every((n: unknown) => typeof n === "number" && Number.isInteger(n) && n >= 1 && n <= count && n !== i + 1))) {
        return `task after must be an array of at most ${count} prerequisite task numbers from 1 to ${count}, excluding itself`;
      }
    }
  }
  if (name === "notify") return chars("title", 120) ?? bytes("body", 2 * 1024);
  if (name === "request_review") {
    return bytes("summary", 4 * 1024) ?? (Array.isArray(args.paths) && args.paths.length > 50 ? "paths must contain at most 50 entries" : undefined);
  }
  if (name === "follow_worktree" && args.path !== undefined) {
    if (typeof args.path !== "string" || !path.isAbsolute(args.path)) return "path must be an absolute directory";
    return bytes("path", 4096) ?? (/\p{Cc}/u.test(args.path) ? "path must not contain control characters" : undefined);
  }
  if (name === "send_prompt" || name === "wait_session" || name === "answer_question" || name === "finish_worktree") {
    if (typeof args.session !== "string" || !args.session.trim() || Buffer.byteLength(args.session) > 32) return "session must be a non-empty handle of at most 32 bytes";
    if (name === "send_prompt") {
      if (typeof args.prompt !== "string" || Buffer.byteLength(args.prompt) === 0) return "prompt must contain 1 to 16384 bytes";
      return bytes("prompt", 16 * 1024);
    }
  }
  if (name === "child_changes") {
    if (typeof args.session !== "string" || !/^s-[0-9a-f]{8}$/.test(args.session) || Object.keys(args).length !== 1) {
      return "session must be the handle of a child you opened; no path or other argument is accepted";
    }
  }
  if (name === "watch_session" || name === "message_session") {
    if (typeof args.session !== "string" || !args.session.trim()) return "session must be a non-empty ref or session id";
  }
  if (name === "wait_session" || name === "watch_session") {
    if (args.background !== undefined && typeof args.background !== "boolean") return "background must be a boolean";
    const maximum = args.background === true ? 86400 : 3600;
    if (args.timeout_seconds !== undefined && (typeof args.timeout_seconds !== "number" || !Number.isInteger(args.timeout_seconds) || args.timeout_seconds < 1 || args.timeout_seconds > maximum)) return `timeout_seconds must be an integer from 1 to ${maximum}`;
    if (name === "watch_session" && args.next !== undefined && typeof args.next !== "boolean") return "next must be a boolean";
  }
  if (name === "message_session") {
    const length = typeof args.text === "string" ? Buffer.byteLength(args.text) : 0;
    if (length < 1 || length > 8192) return "text must contain 1 to 8192 bytes";
    if (args.wake !== undefined && typeof args.wake !== "boolean") return "wake must be a boolean";
  }
  if (name === "report") {
    if (typeof args.text !== "string" || Buffer.byteLength(args.text) < 1 || Buffer.byteLength(args.text) > 4096) return "text must contain 1 to 4096 bytes";
    if (args.kind !== undefined && !["progress", "blocked", "done"].includes(args.kind as string)) return "kind must be progress, blocked or done";
  }
  if (name === "answer_question") {
    if (typeof args.question !== "string" || args.question.length === 0 || Buffer.byteLength(args.question) > 32) return "question must contain 1 to 32 bytes";
    if (args.decision !== undefined && args.decision !== "once" && args.decision !== "deny") return "decision must be once or deny";
    if (args.decline !== undefined && args.decline !== true) return "decline must be true";
    if (args.cards !== undefined && (!Array.isArray(args.cards) || args.cards.length > 40 || !args.cards.every((c: unknown) => c === true || c === false || c === null))) return "cards must contain at most 40 entries of true, false or null";
    const error = bytes("choice", 16 * 1024) ?? bytes("text", 16 * 1024);
    if (error) return error;
    const choicesError = (choices: unknown, label: string): string | undefined => {
      if (!Array.isArray(choices)) return undefined;
      if (choices.length > 40) return `${label} must contain at most 40 choices`;
      for (const choice of choices) if (typeof choice === "string" && Buffer.byteLength(choice) > 16 * 1024) return `${label} entries must be at most 16384 bytes`;
      return undefined;
    };
    const choices = choicesError(args.choices, "choices");
    if (choices) return choices;
    if (Array.isArray(args.fields)) {
      if (args.fields.length > 40) return "fields must contain at most 40 fields";
      for (const field of args.fields) {
        if (!object(field)) return "fields must contain answer objects";
        if (typeof field.text === "string" && Buffer.byteLength(field.text) > 16 * 1024) return "field text must be at most 16384 bytes";
        const error = choicesError(field.choices, "field choices");
        if (error) return error;
      }
    }
  }
  if (name === "show_changes" && typeof args.path === "string" && (path.isAbsolute(args.path) || path.normalize(args.path).split(path.sep)[0] === "..")) return "path must be repo-relative";
  return undefined;
}

const IS_WIN = process.platform === "win32";
const DIR = IS_WIN ? undefined : process.env.OMPDECK_CTL_DIR;
// A named pipe has no owner/mode check, so a connection must prove it knows OMPDECK_CTL_TOKEN (derived by OmpDeck from
// a private per-user secret) before it is sent anything or heard.
const TOKEN = IS_WIN ? process.env.OMPDECK_CTL_TOKEN : undefined;
const PIPE = IS_WIN && TOKEN ? process.env.OMPDECK_CTL_PIPE : undefined;
const LOG = process.env.OMPDECK_CTL_LOG; // debug only
const log = (s: string) => {
  if (!LOG) return;
  try { fs.appendFileSync(LOG, `${new Date().toISOString()} ${s}\n`); } catch {}
};

// Explicit subprocess environments keep the real index untouched, including linked worktrees.
async function captureCheckpoint(ctx: ExtensionContext, signal: AbortSignal, deadline: number): Promise<void> {
  const environment: Record<string, string | undefined> = { ...process.env, LC_ALL: "C", GIT_TERMINAL_PROMPT: "0", GIT_AUTHOR_NAME: "OmpDeck", GIT_AUTHOR_EMAIL: "checkpoints@omp-deck.local", GIT_COMMITTER_NAME: "OmpDeck", GIT_COMMITTER_EMAIL: "checkpoints@omp-deck.local" };
  delete environment.GIT_INDEX_FILE;
  const run = (cwd: string, args: string[], index?: string, input?: Uint8Array): Promise<{ code: number; stdout: string; stderr: string; bytes: Buffer }> => {
    signal.throwIfAborted();
    if (Date.now() >= deadline) throw new Error("checkpoint budget exceeded");
    const { promise, resolve, reject } = Promise.withResolvers<{ code: number; stdout: string; stderr: string; bytes: Buffer }>();
    const child = execFile("git", ["--no-optional-locks", "-c", "core.fsmonitor=false", "-C", cwd, ...args], {
      env: { ...environment, ...(index ? { GIT_INDEX_FILE: index } : {}) },
      encoding: null, windowsHide: true, timeout: Math.max(1, deadline - Date.now()), killSignal: "SIGKILL", signal, maxBuffer: 16 * 1024 * 1024,
    }, (error, stdout, stderr) => {
      if (error && (typeof error.code !== "number" || error.killed || signal.aborted)) { reject(error); return; }
      resolve({ code: error?.code ?? 0, stdout: stdout.toString("utf8").replace(/\r?\n$/, ""), stderr: stderr.toString("utf8"), bytes: stdout });
    });
    child.stdin?.on("error", reject);
    child.stdin?.end(input);
    return promise;
  };
  const found = await run(ctx.cwd, ["rev-parse", "--show-toplevel"]);
  if (found.code === 128) return;
  if (found.code !== 0) throw new Error(found.stderr);
  const repo = found.stdout;
  const git = async (args: string[], index?: string, input?: Uint8Array): Promise<string> => {
    const result = await run(repo, args, index, input);
    if (result.code !== 0) throw new Error(result.stderr || `git ${args[0]} failed`);
    return result.stdout;
  };
  const session = ctx.sessionManager.getSessionId();
  if (!/^[A-Za-z0-9_-]{1,200}$/.test(session)) throw new Error("invalid checkpoint session id");
  let entry = "", prompt = "";
  const branch = ctx.sessionManager.getBranch();
  for (let i = branch.length - 1; i >= 0; i--) {
    const item = branch[i];
    if (item.type !== "message" || item.message.role !== "user") continue;
    entry = item.id.replace(/[\r\n]/g, " ");
    const content = item.message.content;
    const text = typeof content === "string" ? content : content.filter(part => part.type === "text").map(part => part.text).join(" ");
    let length = 0;
    for (const ch of text.replace(/[\u0000-\u001f\u007f-\u009f]/g, " ").replace(/\s+/g, " ").trim()) {
      if (length++ === 120) break;
      prompt += ch;
    }
    break;
  }
  const directory = await fs.promises.mkdtemp(path.join(os.tmpdir(), "ompdeck-checkpoint-"));
  const index = path.join(directory, "index");
  try {
    const realIndex = await git(["rev-parse", "--path-format=absolute", "--git-path", "index"]);
    try { await fs.promises.copyFile(realIndex, index); }
    catch (error) {
      if (!object(error) || error.code !== "ENOENT") throw error;
      await git(["read-tree", "--empty"], index);
    }
    const listed = await run(repo, ["ls-files", "-v", "-z"], index);
    if (listed.code !== 0) throw new Error(listed.stderr);
    const assumed: Buffer[] = [];
    for (let start = 0; start < listed.bytes.length;) {
      const end = listed.bytes.indexOf(0, start);
      if (end < 0) throw new Error("malformed index flags");
      const tag = listed.bytes[start];
      if (tag >= 97 && tag <= 122) {
        if (listed.bytes[start + 1] !== 32) throw new Error("malformed index flags");
        assumed.push(listed.bytes.subarray(start + 2, end + 1));
      }
      start = end + 1;
    }
    if (assumed.length) await git(["update-index", "--no-assume-unchanged", "-z", "--stdin"], index, Buffer.concat(assumed));
    await git(["add", "-A", "--", "."], index);
    const tree = await git(["write-tree"], index);
    const prefix = `refs/ompdeck/checkpoints/${session}/`;
    const raw = await git(["for-each-ref", "--format=%(refname)%00%(objectname)%00%(tree)%00", prefix]);
    const fields = raw.split("\0");
    const refs: { seq: number; commit: string; tree: string }[] = [];
    for (let i = 0; i + 2 < fields.length; i += 3) {
      const name = fields[i].replace(/^[\r\n]+/, "");
      if (!name.startsWith(prefix)) continue;
      const suffix = name.slice(prefix.length);
      if (!/^\d+$/.test(suffix)) continue;
      const seq = Number(suffix);
      if (Number.isSafeInteger(seq) && seq <= 0xffffffff) refs.push({ seq, commit: fields[i + 1], tree: fields[i + 2] });
    }
    refs.sort((a, b) => b.seq - a.seq);
    if (refs[0]?.tree === tree) return;
    const seq = (refs[0]?.seq ?? 0) + 1;
    if (seq > 0xffffffff) throw new Error("checkpoint sequence exhausted");
    const head = await run(repo, ["rev-parse", "--verify", "HEAD"]);
    const message = `ompdeck checkpoint\n\nsession: ${session}\nentry: ${entry}\nprompt: ${prompt}\nkind: turn\nat: ${Date.now()}\n`;
    const commit = await git(["commit-tree", tree, ...(head.code === 0 ? ["-p", head.stdout] : []), "-m", message]);
    await git(["update-ref", `${prefix}${String(seq).padStart(6, "0")}`, commit, "0".repeat(commit.length)]);
    for (const old of refs.slice(49)) await git(["update-ref", "-d", `${prefix}${String(old.seq).padStart(6, "0")}`, old.commit]);
  } finally {
    await fs.promises.rm(directory, { recursive: true, force: true });
  }
}
const G = globalThis as any; // process-wide: the factory runs for the main session and for every subagent session

const overlayFile = (() => {
  const last = (process.env.PI_CONFIG_FILES ?? "").split(path.delimiter).filter(Boolean).at(-1);
  return last && path.basename(last) === "omp-overlay.yml" ? last : null;
})();

export default async function ompdeckCtl(api: any) {
  if (!DIR && !PIPE) return; // not launched by OmpDeck -> inert
  try {
    // Internal modules are bundled in the omp binary; literal specifiers only (non-literal dynamic import fails).
    let AgentLifecycleManager: any, AgentRegistry: any, sessionFileBelongsToRoot: any, SessionManager: any;
    try {
      ({ AgentLifecycleManager } = await import("@oh-my-pi/pi-coding-agent/registry/agent-lifecycle"));
      ({ AgentRegistry } = await import("@oh-my-pi/pi-coding-agent/registry/agent-registry"));
      ({ sessionFileBelongsToRoot } = await import("@oh-my-pi/pi-coding-agent/registry/persisted-agents"));
    } catch (e) { log("internal import failed: " + e); return; }
    // Optional: only fork_at needs it; without it that op answers with an error.
    try { ({ SessionManager } = await import("@oh-my-pi/pi-coding-agent/session/session-manager")); } catch (e) { log("session-manager import failed: " + e); }
    // Keep live control available on omp builds without the handoff driver.
    if (overlayFile && !G.__ompdeckHandoff) {
      try {
        const { installHandoff } = await import("./ompdeck-handoff.ts");
        installHandoff(overlayFile);
        G.__ompdeckHandoff = true;
      } catch (e) { log("handoff API unavailable: " + e); }
    }
    // Optional: the live view of the browser tool's pages. Nothing is loaded for it: omp's own session imports the module.
    let browser: typeof BrowserView | undefined;
    try {
      browser = await import("./ompdeck-browser.ts");
      if (!browser.available) browser = undefined;
    } catch (e) { log("browser view unavailable: " + e); }
    // Static imports would fail the entire extension on older omp; only parking depends on these exports.
    let readParkHeader: typeof readSessionHeaderId | undefined;
    let worktreeOnExit: typeof cfgWorktreeOnExit | undefined;
    try {
      ({ readSessionHeaderId: readParkHeader } = await import("@oh-my-pi/pi-coding-agent/session/session-loader"));
      ({ cfgWorktreeOnExit: worktreeOnExit } = await import("@oh-my-pi/pi-coding-agent/task/settings"));
    } catch (e) { log("parking API import failed: " + e); }
    // Optional (omp >= 19.8.2): `steeringTarget`. Under `aside` a message typed while omp works is answered in a side
    // conversation instead of steering the run; the `steer` command is the way to steer it anyway.
    let steeringTarget: { get(settings: unknown): unknown } | undefined;
    try { steeringTarget = ((await import("@oh-my-pi/pi-coding-agent/modes/settings")) as Record<string, any>).cfgSteeringTarget; } catch {}
    // Optional: the /context breakdown. Literal specifiers; a missing module just omits `context` from snapshots.
    let contextRuntime: any;
    try { contextRuntime = await import("@oh-my-pi/pi-coding-agent/session/context-usage-runtime"); } catch (e) { log("context-usage-runtime import failed: " + e); }
    // Optional: per-tool schema tokens for the /context tooltip (else a plain token count). Since omp 19.2.1 the
    // estimator lives in the coding agent and takes `{ sourceRevision, pruneDescriptions }`. Never fall back to its old
    // `@oh-my-pi/pi-tui/…` home: omp >= 19.3 refuses to load an extension that names any pi-tui subpath, even in a
    // guarded dynamic import (tests/extension_imports.rs).
    let estimateToolSchema: ((tools: unknown[], tokenizer: unknown, revision: number, prune: boolean) => number) | undefined;
    try {
      const { estimateToolSchemaTokens: est } = await import("@oh-my-pi/pi-coding-agent/session/context-usage");
      if (typeof est === "function") estimateToolSchema = (tools, tokenizer, sourceRevision, pruneDescriptions) => est(tools, tokenizer, { sourceRevision, pruneDescriptions });
    } catch {}
    if (!estimateToolSchema) log("tool schema estimator unavailable");
    // Optional: live IRC unread counts (`createAgentHubRuntime({}).irc.unreadCount(id)`). A missing
    // module (older omp) just leaves `unread` null in snapshots. Cached like the context imports:
    // constructing the runtime once keeps every snapshot cheap and never throws into omp.
    let hubRuntime: any = null;
    try { hubRuntime = (await import("@oh-my-pi/pi-coding-agent/modes/agent-hub-runtime")).createAgentHubRuntime({}); } catch (e) { log("agent-hub-runtime import failed: " + e); }
    // Optional (omp >= 19.2.1, where the modules moved into the coding agent): the HTML-form ask; without it a formDialog
    // request gets no pending entry (the TUI dialog still runs).
    let formLib: any;
    try {
      const parse: Record<string, unknown> = await import("@oh-my-pi/pi-coding-agent/tools/html-form/parse");
      const data: Record<string, unknown> = await import("@oh-my-pi/pi-coding-agent/tools/html-form/data");
      if (["parseHtmlForm", "spansText"].every(k => typeof parse[k] === "function")
        && ["fieldQuestions", "defaultFormData", "choiceValue", "textValue", "fieldError"].every(k => typeof data[k] === "function")) {
        formLib = { ...parse, ...data };
      }
    } catch {}
    if (!formLib) log("html-form API unavailable");
    const [major, minor, patch] = String(VERSION).split(".").map(Number);
    const richForms = !!formLib && (major > 19 || major === 19 && (minor > 8 || minor === 8 && patch >= 4));
    // Old omp builds do not export this plan helper. Only advertise a review we can revalidate.
    let readPlan: typeof readPlanFile | undefined;
    try { ({ readPlanFile: readPlan } = await import("@oh-my-pi/pi-coding-agent/plan-mode/plan-files")); } catch {}
    if (!AgentLifecycleManager || !AgentRegistry || typeof sessionFileBelongsToRoot !== "function") { log("internal API missing"); return; }

    // omp's TUI controller: every dialog the TUI opens reaches one of its dialog methods, including the ones omp opens
    // itself without `ctx.ui` (cfg:// approvals, tool feedback, plan-reserve confirm), and it binds the extension hooks.
    // Older omp does not bundle this module, so the import must stay optional: version drift must not stop the
    // extension loading.
    let uiProto: any;
    try {
      uiProto = (await import("@oh-my-pi/pi-coding-agent/modes/controllers/extension-ui-controller")).ExtensionUiController?.prototype;
    } catch (e) { log("ui controller unavailable: " + e); }
    // The extension UI can read text but cannot clear image attachments. Observe the TUI
    // controller when it binds the hooks.
    if (!G.__ompdeckComposers) {
      const init = uiProto?.initHooksAndCustomTools;
      if (typeof init === "function") {
        const composers = new WeakMap<object, DraftComposer>();
        uiProto.initHooksAndCustomTools = function (this: ComposerController, ...args: unknown[]) {
          if (this.ctx?.session && this.ctx.composer) composers.set(this.ctx.session, this.ctx.composer);
          return init.apply(this, args);
        };
        G.__ompdeckComposers = composers;
      } else log("composer access unavailable");
    }

    const isMain = (ctx: any) => ctx?.agent?.kind === "main";
    if (process.env.OMPDECK_CHECKPOINTS === "1") {
      let checkpointed = false;
      const readOnly: Record<string, true> = { read: true, grep: true, glob: true, find: true, ast_grep: true, web_search: true, security_scan: true, ask: true, wait: true, todo: true, think: true, yield: true, goal: true };
      api.on("agent_start", (_event: unknown, ctx: ExtensionContext) => { if (ctx.agent.kind === "main") checkpointed = false; });
      api.on("tool_call", async (event: { toolName: string }, ctx: ExtensionContext) => {
        if (ctx.agent.kind !== "main" || checkpointed || Object.hasOwn(readOnly, event.toolName)
          || (event.toolName.startsWith("ompdeck_") && event.toolName !== "ompdeck_finish_worktree")) return;
        checkpointed = true;
        const controller = new AbortController();
        const { promise: timeout, reject } = Promise.withResolvers<never>();
        const timer = setTimeout(() => { controller.abort(); reject(new Error("checkpoint budget exceeded")); }, 15000);
        try {
          await Promise.race([captureCheckpoint(ctx, controller.signal, Date.now() + 15000), timeout]);
        } catch (error) { log("checkpoint skipped: " + error); }
        finally { clearTimeout(timer); }
      });
    }
    api.on("session_start", (_ev: any, ctx: any) => { try { if (isMain(ctx)) start(ctx); } catch (e) { log("start failed: " + e); } });
    api.on("session_switch", (ev: any, ctx: any) => { try { if (isMain(ctx)) { log(`session_switch ${ev?.reason}`); G.__ompdeckCtl?.setCtx(ctx); G.__ompdeckCtl?.recompute(); } } catch (e) { log("switch failed: " + e); } });
    // Context numbers move on these; `recompute` is cheap (cached per message) and never throws.
    for (const name of ["agent_end", "turn_end", "model_select", "session_compact"]) {
      try { api.on(name, (_ev: any, ctx: any) => { try { if (isMain(ctx)) G.__ompdeckCtl?.recompute(); } catch (e) { log(name + " failed: " + e); } }); } catch (e) { log("on " + name + " failed: " + e); }
    }
    for (const name of ["tool_execution_end", "goal_updated", "session_tree", "session_branch"]) {
      try { api.on(name, (_ev: unknown, ctx: ExtensionContext) => { try { if (isMain(ctx)) G.__ompdeckCtl?.schedule(); } catch (e) { log(name + " failed: " + e); } }); } catch (e) { log("on " + name + " failed: " + e); }
    }
    for (const event of ["plan_review_requested", "plan_review_resolved"]) {
      try { api.on(event, (_ev: unknown, ctx: any) => { if (isMain(ctx)) G.__ompdeckCtl?.syncPlan(ctx); }); } catch {}
    }
    api.on("session_shutdown", (_ev: any, ctx: any) => { try { if (isMain(ctx)) stop(); } catch (e) { log("stop failed: " + e); } });

    function start(ctx: any) {
      if (G.__ompdeckCtl) { G.__ompdeckCtl.setCtx(ctx); G.__ompdeckCtl.recompute(); return; }
      const registry = AgentRegistry.global();
      const clients = new Set<ToolClient>();
      let mainCtx = ctx;
      let pending: any;
      const rootFile = (): string | null => { try { return mainCtx.sessionManager.getSessionFile?.() ?? null; } catch { return null; } };
      const mainIdle = (): boolean | null => { try { return typeof mainCtx.isIdle === "function" ? !!mainCtx.isIdle() : null; } catch { return null; } };
      const mainLeaf = (): string | null => { try { return mainCtx.sessionManager.getLeafId?.() ?? null; } catch { return null; } };
      // `getEntries()` copies the whole journal; the live view (never mutated here) only needs its last element read.
      const mainTail = (): string | null => {
        try {
          const sm = mainCtx.sessionManager;
          const entries = typeof sm.getEntriesView === "function" ? sm.getEntriesView() : sm.getEntries?.();
          return entries?.at(-1)?.id ?? null;
        } catch { return null; }
      };

      // ---- memory profiles: idle runtime trim ----
      // OmpDeck's settings overlay (named last in PI_CONFIG_FILES) carries `# ompdeck-runtime: trim=<seconds>` when the
      // device's memory profile trims idle runtimes (deck_core::omp::overlay). Without the line (Use omp settings,
      // Performance, an older OmpDeck, standalone omp) nothing below changes the runtime. The file is read once at start
      // and once per quiet period, never on a clock of its own, so a running session follows a profile change.
      const shrink: (() => void) | undefined = typeof (globalThis as any).Bun?.shrink === "function" ? () => (globalThis as any).Bun.shrink() : undefined;
      const TRIM_RECHECK_MS = 60_000; // a waiting trim re-reads the policy at least this often (low memory shortens it)
      const TRIM_OFF_CHECK_S = 30; // quiet time before a session without the line looks again
      let trimSecs = 0, trimTimer: any, trimDirty = false, lastWork = 0, trimClosed = false;
      const readTrimSecs = async (): Promise<number> => {
        let secs = 0;
        try {
          const m = /^# ompdeck-runtime: trim=(\d{1,5})\s*$/m.exec(await fs.promises.readFile(overlayFile!, "utf8"));
          if (m) secs = Math.min(Math.max(Number(m[1]), 1), 86_400);
        } catch {}
        return (trimSecs = secs);
      };
      const runtimeBusy = (): boolean => {
        try {
          if (mainIdle() !== true) return true;
          const sess = mainSession();
          if (!sess || sess.isStreaming !== false || sess.isCompacting === true || sess.isBashRunning === true || sess.isEvalRunning === true) return true;
          if ((sess.asyncJobManager?.getAllJobs?.() ?? []).some((job: any) => job?.status === "running")) return true;
          return (registry.list() as AgentRef[]).some(ref => ref.kind !== "main" && ref.status === "running");
        } catch { return true; }
      };
      const armTrim = (ms: number) => { trimTimer = setTimeout(trimCheck, Math.min(Math.max(ms, 250), TRIM_RECHECK_MS)); trimTimer.unref?.(); };
      async function trimCheck() {
        trimTimer = undefined;
        const secs = await readTrimSecs();
        if (trimClosed || trimTimer) return;
        // Off: stay as omp runs on its own; the next finished work looks again after its quiet period.
        if (!secs || !trimDirty) return;
        const wait = lastWork + secs * 1000 - Date.now();
        if (wait > 0) return armTrim(wait);
        // Still working (a long job or subagent raises no event of its own while it runs): look again later.
        if (runtimeBusy()) return armTrim(secs * 1000);
        trimDirty = false;
        // JavaScriptCore runs this when the event loop is next idle: a full collection, dropping compiled code (rebuilt on
        // use), and returning freed pages to the OS. No object a live or parked agent can reach is touched.
        shrink!();
        log(`runtime trimmed after ${secs}s quiet`);
      }
      // Work that leaves garbage behind: a main turn or compaction ended, an agent started, stopped or parked.
      const trimTouch = () => {
        if (!overlayFile || !shrink || trimClosed) return;
        lastWork = Date.now();
        trimDirty = true;
        if (!trimTimer) armTrim((trimSecs || TRIM_OFF_CHECK_S) * 1000);
      };
      if (overlayFile) void readTrimSecs();

      // A disposed subagent session stays reachable through its agent's log context: logger's AsyncLocalStorage frames
      // keep that object, whose `sessionId` getter closes over the session manager (and through it the session and its
      // last job row). Once omp has released the session's retained memory its id can no longer change, so the getter
      // is replaced in place by its final value. Only while a memory profile trims; anything unexpected is left alone.
      const logContextSeen = new WeakSet<object>();
      const releaseLogContext = (ref: any) => {
        const sess = ref?.session;
        if (!overlayFile || ref.kind !== "sub" || typeof sess !== "object" || sess === null || logContextSeen.has(sess)) return;
        logContextSeen.add(sess);
        const ctx = sess.agent?.logContext;
        if (typeof ctx !== "object" || ctx === null || typeof sess.addRetainedMemoryRelease !== "function") return;
        sess.addRetainedMemoryRelease(() => {
          if (!trimSecs) return;
          try {
            const d = Object.getOwnPropertyDescriptor(ctx, "sessionId");
            if (!d || typeof d.get !== "function" || d.set || !d.configurable) return;
            const id = ctx.sessionId;
            if (typeof id === "string") Object.defineProperty(ctx, "sessionId", { value: id, enumerable: d.enumerable, configurable: true, writable: false });
          } catch (e) { log("log context release failed: " + e); }
        });
      };
      const onRegistry = (ev: any) => {
        try { if (ev?.ref) { releaseLogContext(ev.ref); if (ev.type !== "metadata_changed") trimTouch(); } } catch (e) { log("registry observer failed: " + e); }
        schedule();
      };

      const MAX_BACKLOG = 64 * 1024 * 1024;
      const disconnect = (s: ToolClient) => {
        // Bun may not emit close after an error/destroy; settle tools synchronously, idempotently.
        onClose(s);
        try { if (PIPE) s.destroy?.(); else s.terminate?.(); } catch {}
      };
      const drain = (s: ToolClient) => {
        const writer = s.data.writer;
        if (writer.closed) return;
        try {
          while (writer.queue.length) {
            const entry = writer.queue[0];
            const tail = entry.bytes.subarray(entry.offset);
            const written = s.write(tail);
            // node:net owns its buffer even when write returns false; Bun owns no unsent bytes.
            if (typeof written === "number") {
              if (written < 0) { disconnect(s); return; }
              entry.offset += written;
              writer.bytes -= written;
              if (written > 0 && writer.snapshot === entry) writer.snapshot = undefined;
              if (entry.offset < entry.bytes.length) return; // only drain may resume this tail
            } else {
              writer.bytes -= tail.length;
              if (writer.snapshot === entry) writer.snapshot = undefined;
            }
            writer.queue.shift();
            if ((s.writableLength ?? 0) + writer.bytes > MAX_BACKLOG) { disconnect(s); return; }
          }
        } catch { disconnect(s); }
      };
      const write = (s: ToolClient, line: string, snapshot = false) => {
        const writer = s.data.writer;
        if (writer.closed) return;
        const bytes = Buffer.from(line);
        const queued = snapshot ? writer.snapshot : undefined;
        const wasEmpty = writer.queue.length === 0;
        if (queued) {
          writer.bytes += bytes.length - queued.bytes.length;
          queued.bytes = bytes; // only untouched snapshots can be coalesced
          // New snapshot content must follow replies enqueued since the old snapshot.
          if (writer.queue.at(-1) !== queued) {
            writer.queue.splice(writer.queue.indexOf(queued), 1);
            writer.queue.push(queued);
          }
        } else {
          const entry = { bytes, offset: 0 };
          writer.queue.push(entry);
          writer.bytes += bytes.length;
          if (snapshot) writer.snapshot = entry;
        }
        if (writer.bytes + (s.writableLength ?? 0) > MAX_BACKLOG) { disconnect(s); return; }
        if (wasEmpty) drain(s); // never retry a blocked socket until its drain notification
      };
      // Only this main-session factory registers tools. Subagent factories never see these definitions.
      type PendingTool = { owner?: ToolClient; message: unknown; finish(result: ToolResult): void };
      const pendingTools = new Map<number, PendingTool>();
      let toolSeq = 0;
      const dispatchTools = () => {
        let owner: ToolClient | undefined;
        for (const client of clients) if (client.data.tools) { owner = client; break; }
        if (!owner) return;
        for (const entry of pendingTools.values()) {
          if (entry.owner) continue;
          if (!clients.has(owner)) break;
          entry.owner = owner;
          write(owner, JSON.stringify(entry.message) + "\n");
        }
      };
      const executeTool = async (name: ToolName, args: Record<string, unknown>, signal: AbortSignal | undefined, context: ExtensionContext): Promise<ToolResult> => {
        if (context.agent.kind !== "main") return toolResult("OmpDeck tools are only available to the main agent", true);
        const invalid = toolArgError(name, args);
        if (invalid) return toolResult(invalid, true);
        const cancelled = toolResult(name === "request_review" ? "Review request cancelled" : "OmpDeck request cancelled", true);
        if (signal?.aborted) return cancelled;
        const id = ++toolSeq;
        const { promise, resolve } = Promise.withResolvers<ToolResult>();
        const abort = () => {
          const owner = pendingTools.get(id)?.owner;
          if (owner) write(owner, JSON.stringify({ t: "tool_cancel", id }) + "\n");
          finish(cancelled);
        };
        const timer = setTimeout(() => {
          if (!pendingTools.get(id)?.owner) finish(toolResult("OmpDeck is not connected to this session", true));
        }, 5000);
        const finish = (result: ToolResult) => {
          if (!pendingTools.delete(id)) return;
          clearTimeout(timer);
          signal?.removeEventListener("abort", abort);
          resolve(result);
        };
        pendingTools.set(id, { message: { t: "tool", id, name, args, root: rootFile() }, finish });
        signal?.addEventListener("abort", abort, { once: true });
        dispatchTools();
        return promise;
      };
      if (!toolProcess.__ompdeckTools) {
        const enabled = new Set((process.env.OMPDECK_TOOLS ?? "").split(",").map(s => s.trim()));
        const definitions = {
          open_session: {
            label: "Open OmpDeck session", approval: "exec",
            description: "Start a separate interactive omp session in an OmpDeck tab (not a headless task subagent: it has its own tab, turns and dialogs, and the user can type into it). Returns a handle for ompdeck_send_prompt, ompdeck_wait_session, ompdeck_answer_question and ompdeck_finish_worktree. cwd defaults to this directory; placement defaults to tab. worktree gives the child its own git worktree (branch/base optional); use one per parallel child. The result includes its worktree, branch and merge base. forward_questions defaults to true: child dialogs arrive as messages; answer with ompdeck_answer_question only when the user asked you to.",
            parameters: Type.Object({ prompt: Type.Optional(Type.String({ description: "Initial prompt, at most 16 KiB." })), cwd: Type.Optional(Type.String({ description: "Absolute existing directory; defaults to this session's cwd. With worktree, must be inside a git repo with commits." })), model: Type.Optional(Type.String()), placement: Type.Optional(Type.Union([Type.Literal("tab"), Type.Literal("split_right"), Type.Literal("split_down")])), title: Type.Optional(Type.String({ description: "Session title, at most 80 characters." })), forward_questions: Type.Optional(Type.Boolean({ description: "default true: child questions are forwarded as messages; answer only when the user asked you to." })), worktree: Type.Optional(Type.Object({ branch: Type.Optional(Type.String({ maxLength: 200, description: "New branch, at most 200 characters; defaults to wt/<timestamp>." })), base: Type.Optional(Type.String({ maxLength: 200, description: "Base ref, at most 200 characters; defaults to the primary checkout's current branch, else HEAD." })) })) }),
          },
          notify: {
            label: "Notify OmpDeck user", approval: "read",
            description: "Post a notification to the user in OmpDeck's inbox (and as a desktop pop-up per the user's settings), not a chat message: finished long work, a blocker, or a decision needed. One-way: no reply comes back (to collect review comments use ompdeck_request_review). Rate-limited. Returns Posted, or Agent notifications are turned off (not an error).",
            parameters: Type.Object({ title: Type.String({ description: "Notification title, at most 120 characters." }), body: Type.Optional(Type.String({ description: "Additional context, at most 2 KiB." })), level: Type.Optional(Type.Union([Type.Literal("info"), Type.Literal("success"), Type.Literal("warning"), Type.Literal("error")])) }),
          },
          show_changes: {
            label: "Show OmpDeck changes", approval: "read",
            description: "Open this session's Changes panel in OmpDeck, optionally selecting a repo-relative path. Does not wait for the user (to collect comments use ompdeck_request_review). Returns Opened the Changes panel (N changed files).",
            parameters: Type.Object({ path: Type.Optional(Type.String({ description: "Repository-relative file to select." })) }),
          },
          request_review: {
            label: "Request OmpDeck review", approval: "read",
            description: "Ask the user to review changes in OmpDeck's Changes panel (opened for them) and wait for their comments. Provide an optional summary (at most 4 KiB) and up to 50 paths to highlight. Returns review comments, The user had no comments, or The user dismissed the review request. Stop cancels the request.",
            parameters: Type.Object({ summary: Type.Optional(Type.String({ description: "What to review, at most 4 KiB." })), paths: Type.Optional(Type.Array(Type.String(), { description: "At most 50 paths to highlight." })) }),
          },
          sessions: {
            label: "List OmpDeck sessions", approval: "read",
            description: "List up to 30 OmpDeck sessions (its tabs and session history; not omp's agent://peers list, whose PIDs do not work with OmpDeck tools). Each row has a ref for ompdeck_watch_session and ompdeck_message_session, title, directory, busy/idle/needs attention/exited status, model, open-tab state, progress and last reply (up to 300 characters). Rows of sessions you opened also carry their handle for the child-session tools.",
            parameters: Type.Object({}),
          },
          send_prompt: {
            label: "Send prompt to OmpDeck session", approval: "exec",
            description: "Give a session you opened a new prompt, as if the user typed it into its composer. mode send needs the session idle; follow_up queues after the current turn; steer interrupts it. Refused while the user has a draft in its composer or it waits on a dialog. The prompt becomes what ompdeck_wait_session waits for. To pass information without prompting, use ompdeck_message_session where available; to answer its dialog, ompdeck_answer_question.",
            parameters: Type.Object({ session: Type.String({ description: "Handle from ompdeck_open_session or ompdeck_fan_out, or the session's ref from ompdeck_sessions; at most 32 bytes." }), prompt: Type.String({ description: "Prompt text, 1 to 16 KiB." }), mode: Type.Optional(Type.Union([Type.Literal("send"), Type.Literal("follow_up"), Type.Literal("steer")])) }),
          },
          wait_session: {
            label: "Wait for OmpDeck session", approval: "read",
            description: "Wait until a session you opened finishes the turn of the last prompt you gave it (with ompdeck_open_session, ompdeck_fan_out or ompdeck_send_prompt; messages and reports do not change it) and return its final reply (default 600 s, max 3600). Returns early if it needs the user's attention or exits; a blocking wait returns a forwarded question the session waits on, a background wait keeps waiting (the question arrives as its own message). background: true returns immediately and the result arrives later as a message; you can keep working. Background waits have no timeout by default, or an explicit timeout of up to 86400 seconds. To follow any other session, use ompdeck_watch_session.",
            parameters: Type.Object({ session: Type.String({ description: "Handle from ompdeck_open_session or ompdeck_fan_out, or the session's ref from ompdeck_sessions; at most 32 bytes." }), timeout_seconds: Type.Optional(Type.Integer({ description: "Wait timeout in seconds: 1 to 3600 normally (default 600), or 1 to 86400 with background true (no default timeout)." })), background: Type.Optional(Type.Boolean({ description: "Return immediately and receive the result later as a message; default false." })) }),
          },
          answer_question: {
            label: "Answer OmpDeck child question", approval: "exec",
            description: "Answer a dialog of a session you opened (forwarded to you as a message with a question id), only when the user asked you to answer that session's questions. For select use choice, or choices for multi-select; for confirm use yes; for input/editor use text; for ask use fields in the listed order; for form use fields in the listed order and, for its swipe cards, cards (true, false or null to skip, per listed card); choice fields use choices, text fields use text; other text is allowed only where the field permits it; decline: true refuses a form marked declinable; for approval use decision once or deny, never session or always grants. Options may be named by label (trimmed, case-insensitive) or listed 1-based number. A prompt or message is not an answer. The user can also answer in that session; the first answer wins.",
            parameters: Type.Object({
              session: Type.String({ description: "Handle from ompdeck_open_session or ompdeck_fan_out, or the session's ref from ompdeck_sessions; 1 to 32 bytes." }),
              question: Type.String({ description: "Question id from the forwarded message; 1 to 32 bytes." }),
              choice: Type.Optional(Type.String({ description: "Single-select option label or listed 1-based number; at most 16 KiB." })),
              choices: Type.Optional(Type.Array(Type.String(), { description: "Multi-select option labels or listed 1-based numbers; at most 40 choices, each at most 16 KiB." })),
              yes: Type.Optional(Type.Boolean({ description: "Answer to a confirmation." })),
              text: Type.Optional(Type.String({ description: "Input/editor answer; at most 16 KiB." })),
              decision: Type.Optional(Type.Union([Type.Literal("once"), Type.Literal("deny")], { description: "Approve this call once or deny it; broader grants are forbidden." })),
              fields: Type.Optional(Type.Array(Type.Object({
                choices: Type.Optional(Type.Array(Type.String(), { description: "Choice-field option labels or listed 1-based numbers; at most 40 choices, each at most 16 KiB." })),
                text: Type.Optional(Type.String({ description: "Text-field answer or permitted other text; at most 16 KiB." })),
              }), { description: "Ask/form answers in listed field order; at most 40 fields." })),
              cards: Type.Optional(Type.Array(Type.Union([Type.Boolean(), Type.Null()]), { description: "Form swipe-card answers in listed card order: true (its yes side), false (its no side) or null (skip); at most 40." })),
              decline: Type.Optional(Type.Literal(true, { description: "Refuse a form marked declinable instead of answering it." })),
            }),
          },
          finish_worktree: {
            label: "Finish OmpDeck worktree", approval: "exec",
            description: "Start OmpDeck's Finish for a worktree session you opened: it is asked to commit and merge following the project's rules, through OmpDeck's per-repository merge queue. Returns once Finish starts; the outcome arrives as a message. OmpDeck removes the worktree only once it is clean and merged. Asking it to merge with ompdeck_send_prompt does none of this.",
            parameters: Type.Object({ session: Type.String({ description: "Handle from ompdeck_open_session or ompdeck_fan_out, or the session's ref from ompdeck_sessions; 1 to 32 bytes." }) }),
          },
          report: {
            label: "Report to OmpDeck parent", approval: "read",
            description: "Report progress, a blocker or completion to the session that opened this one (no ref needed): it reaches the opener as a message and shows in OmpDeck's Orchestration view. kind defaults to progress. A report never ends the opener's ompdeck_wait_session; that ends with your turn. Send only when something changes (rate-limited). Returns Reported to <opener title>.",
            parameters: Type.Object({ text: Type.String({ description: "Report text, 1 byte to 4 KiB." }), kind: Type.Optional(Type.Union([Type.Literal("progress"), Type.Literal("blocked"), Type.Literal("done")])) }),
          },
          fan_out: {
            label: "Fan out OmpDeck sessions", approval: "exec",
            description: "Schedule up to 8 interactive sessions in one call (each like ompdeck_open_session in a tab), each in its own worktree by default. Tasks without prerequisites start in parallel and return child handles. A task with after waits for all its prerequisite tasks' first turns to succeed; it does not start if any prerequisite fails. One combined result message arrives when the group settles (for later prompts use ompdeck_wait_session). forward_questions defaults to true; timeout_seconds optionally limits each child's initial turn to one day.",
            parameters: Type.Object({
              tasks: Type.Array(Type.Object({
                prompt: Type.String({ description: "Task prompt, 1 byte to 16 KiB." }),
                title: Type.Optional(Type.String({ description: "Child title, at most 80 characters." })),
                model: Type.Optional(Type.String()),
                branch: Type.Optional(Type.String({ maxLength: 200, description: "New worktree branch, at most 200 characters; otherwise generated." })),
                after: Type.Optional(Type.Array(Type.Integer({ minimum: 1, maximum: 8 }), { maxItems: 8, description: "1-based numbers of prerequisite tasks in this call (must be within the tasks array; no cycles). Omit or use [] to start independently." })),
              }), { minItems: 1, maxItems: 8 }),
              worktree: Type.Optional(Type.Boolean({ description: "Give each child a new git worktree; default true." })),
              base: Type.Optional(Type.String({ maxLength: 200, description: "Worktree base ref; defaults to the primary checkout's current branch." })),
              cwd: Type.Optional(Type.String({ description: "Absolute existing project directory; defaults to this session's directory." })),
              forward_questions: Type.Optional(Type.Boolean({ description: "Forward child questions as messages; default true." })),
              timeout_seconds: Type.Optional(Type.Integer({ description: "Initial-turn timeout per child, 1 to 86400 seconds; no timeout by default." })),
            }),
          },
          watch_session: {
            label: "Watch OmpDeck session", approval: "read",
            description: "Read-only watch of any OmpDeck session by its ref from ompdeck_sessions, not just sessions you opened. If busy, wait for its current turn to end; if idle, return its last reply immediately. next: true waits for the next turn to start and end. Returns early on attention (it cannot answer that session's dialogs), exit or timeout. background: true returns immediately and delivers the result later as a message. For a session you prompted, ompdeck_wait_session follows your own prompt.",
            parameters: Type.Object({
              session: Type.String({ description: "Any session's ref from ompdeck_sessions (last 8 hex digits), full session id, or unique id prefix of at least 8 hex digits." }),
              next: Type.Optional(Type.Boolean({ description: "Wait for the next turn to start and end; default false." })),
              background: Type.Optional(Type.Boolean({ description: "Return immediately and receive the result later as a message; default false." })),
              timeout_seconds: Type.Optional(Type.Integer({ description: "1 to 3600 seconds normally (default 600); 1 to 86400 with background true (no timeout by default)." })),
            }),
          },
          message_session: {
            label: "Message OmpDeck session", approval: "exec",
            description: "Send a message to another running OmpDeck session by its ref from ompdeck_sessions (sessions you opened included). It reaches that session's agent as a message from you, not as a user prompt: by default it wakes the agent (starts a turn when idle, arrives during the current one when busy); wake: false delivers it with its next turn without starting one. It does not change what ompdeck_wait_session waits for and never touches the target's composer draft. A reply, if any, arrives as a message to your ref. Not omp's agent:// messaging (refs are not PIDs). To give a session you opened a new task, use ompdeck_send_prompt.",
            parameters: Type.Object({
              session: Type.String({ description: "Target session's ref from ompdeck_sessions (last 8 hex digits), full session id, or unique id prefix of at least 8 hex digits." }),
              text: Type.String({ description: "Message text, 1 byte to 8 KiB." }),
              wake: Type.Optional(Type.Boolean({ description: "Wake the target agent to act on the message; default true." })),
            }),
          },
          follow_worktree: {
            label: "Follow worktree in OmpDeck", approval: "read",
            description: "Point OmpDeck's git chip and Changes panel for this session at another git worktree of this repository, e.g. one you created with `git worktree add` to work in parallel. Display only: the session does not move and omp and your tools still run in this session's folder, so keep using `cd <worktree> && …` and absolute paths. Call without path to show this session's own folder again. Returns the folder now shown and its branch.",
            parameters: Type.Object({ path: Type.Optional(Type.String({ description: "Absolute folder inside another git worktree of this repository; omit to show this session's own folder." })) }),
          },
          child_changes: {
            label: "Inspect OmpDeck child changes", approval: "read",
            description: "Inspect the git checkout of a session you opened. Returns changed paths and a bounded patch without modifying the checkout. For linked worktrees, includes committed changes since the merge base. In a shared checkout, shows only staged and unstaged edits and does not attribute them to the child. Untracked paths are listed without contents. Pass only the child handle returned by ompdeck_open_session or ompdeck_fan_out, never a directory or another session's ref.",
            parameters: Type.Object({ session: Type.String({ description: "Handle of a child session you opened (s- followed by eight lowercase hex digits)." }) }),
          },
        } as const;
        const registered: string[] = [];
        for (const name of TOOL_NAMES) {
          if (!enabled.has(name)) continue;
          api.registerTool({
            name: `ompdeck_${name}`, ...definitions[name], loadMode: "essential",
            execute: (_callId: string, args: Record<string, unknown>, signal: AbortSignal | undefined, _onUpdate: unknown, context: ExtensionContext) => executeTool(name, args, signal, context),
          });
          registered.push(`ompdeck_${name}`);
        }
        toolProcess.__ompdeckTools = registered;
      }

      // ---- /context breakdown (omp's computeSessionContextBreakdown + per-tool schema tokens), cached ----
      let contextCache: any = null;
      let contextKey = "";
      const toolTokenCaches = new WeakMap<object, [WeakMap<object, number>, WeakMap<object, number>]>(); // tokenizer -> [full, pruned descriptions] -> tool -> tokens
      const mainSession = (): any => { try { return registry.list().find((r: any) => r.kind === "main")?.session; } catch { return undefined; } };
      const steersAside = (): boolean => { try { return steeringTarget?.get(mainSession()?.settings) === "aside"; } catch { return false; } };
      const modelKey = (): string => { const m = mainSession()?.model; return m ? `${m.provider}/${m.id}` : ""; };
      // The main session's in-memory model and thinking level: the file records them only once the session is persisted (first message).
      const mainModel = (): { selector: string; thinkingLevel: string | null; configured: string | null; alwaysThinks?: true } | null => {
        try {
          const sess = mainSession();
          const key = modelKey();
          if (!sess || !key) return null;
          const level = sess.thinkingLevel;
          const configured = typeof sess.configuredThinkingLevel === "function" ? sess.configuredThinkingLevel() : null;
          return {
            selector: key,
            thinkingLevel: typeof level === "string" ? level : null,
            configured: typeof configured === "string" ? configured : null,
            // omp's `canTurnThinkingOff`: "off" runs such a model at its lowest effort.
            ...(sess.model?.thinking?.requiresEffort && !sess.model.thinking.suppressWhenOff ? { alwaysThinks: true as const } : {}),
          };
        } catch (e) { log("model state failed: " + e); return null; }
      };
      // oauth.identity() can return the first stored login before any request. Only the
      // session-sticky row is evidence of selection; keep the other rows available to pin.
      type Identity = { email: string | null; accountId: string | null; projectId: string | null; orgId: string | null };
      type Account = { provider: string; activeCredentialId: string | null; pinned: boolean; credentials: (Identity & { credentialId: string })[] };
      const idStr = (v: unknown): string | null => (typeof v === "string" && v ? v : null);
      type StoredAccount = Partial<Record<keyof Identity | "active", unknown>> & { credentialId: number | string };
      type AccountSource = { oauth?: { accounts?(provider: string, sessionId: string): unknown } };
      const identityOf = (v: StoredAccount): Identity => ({
        email: idStr(v.email), accountId: idStr(v.accountId), projectId: idStr(v.projectId), orgId: idStr(v.orgId),
      });
      const providerAccounts = (auth: AccountSource | undefined, provider: string, sessionId: string): StoredAccount[] => {
        const list = auth?.oauth?.accounts?.(provider, sessionId);
        return Array.isArray(list) ? list.filter((a: unknown): a is StoredAccount =>
          !!a && typeof a === "object" && "credentialId" in a &&
          (typeof a.credentialId === "number" || (typeof a.credentialId === "string" && a.credentialId !== ""))) : [];
      };
      const mainAccount = (): Account | null => {
        try {
          const sess = mainSession();
          const provider = sess?.model?.provider;
          const auth = sess?.modelRegistry?.authStorage;
          if (typeof provider !== "string" || !provider) return null;
          const accounts = providerAccounts(auth, provider, sess.sessionId);
          if (!accounts.length) return null;
          const active = accounts.find(a => a.active === true);
          const pinned = !!active && auth.sessions?.get?.(provider, sess.sessionId)?.explicit === true;
          return {
            provider, activeCredentialId: active ? String(active.credentialId) : null, pinned,
            credentials: accounts.map(a => ({ credentialId: String(a.credentialId), ...identityOf(a) })),
          };
        } catch (e) { log("account state failed: " + e); return null; }
      };
      const perToolTokens = (sess: any): [string, number][] => {
        const tokenizer = sess.agent?.tokenizer;
        const tools: any[] = sess.agent?.state?.tools ?? [];
        if (!tokenizer || typeof tokenizer.countTokens !== "function" || sess.model?.toolSchemasInContext === false) return [];
        // Counted like omp's /context: pruned descriptions for models whose tool descriptions omp prunes.
        let prune = false;
        try { prune = sess.agent?.prunesToolDescriptions?.(sess.model) === true; } catch {}
        let caches = toolTokenCaches.get(tokenizer);
        if (!caches) { caches = [new WeakMap(), new WeakMap()]; toolTokenCaches.set(tokenizer, caches); }
        const toolTokens = caches[prune ? 1 : 0];
        const out: [string, number][] = [];
        for (const t of tools) {
          if (typeof t?.name !== "string") continue;
          let n = toolTokens.get(t);
          if (n === undefined) {
            try {
              n = estimateToolSchema
                ? estimateToolSchema([t], tokenizer, sess.settings?.revision ?? 0, prune)
                : tokenizer.countTokens([t.name, t.description ?? "", JSON.stringify(t.parameters ?? {})]);
            } catch { n = undefined; }
            if (typeof n === "number" && Number.isFinite(n)) toolTokens.set(t, n);
          }
          if (typeof n === "number" && Number.isFinite(n)) out.push([t.name, Math.max(0, Math.round(n))]);
        }
        return out.sort((a, b) => b[1] - a[1]);
      };
      const mainProgress = () => {
        try {
          const sess = mainSession();
          let truncated = false;
          const cut = (value: string, cap: number): string => {
            if (value.length <= cap) return value;
            let text = "", count = 0;
            for (const ch of value) {
              if (++count === cap && text.length + ch.length < value.length) { truncated = true; return text + "…"; }
              text += ch;
            }
            return text;
          };
          const phases: { name: string; tasks: { content: string; status: string }[] }[] = [];
          let total = 0;
          const source = sess?.getTodoPhases?.() ?? [];
          if (Array.isArray(source)) {
            if (source.length > 16) truncated = true;
            for (const phase of source.slice(0, 16)) {
              if (typeof phase?.name !== "string" || !Array.isArray(phase.tasks)) continue;
              const tasks = [];
              for (const task of phase.tasks) {
                if (total === 80) { truncated = true; break; }
                if (typeof task?.content !== "string" || typeof task.status !== "string") continue;
                tasks.push({ content: cut(task.content, 200), status: task.status });
                total++;
              }
              phases.push({ name: cut(phase.name, 80), tasks });
            }
          }
          let goal: { objective: string; status: string; tokensUsed: number; tokenBudget?: number; timeUsedSeconds: number } | null = null;
          const state = sess?.getGoalModeState?.();
          const g = state?.goal;
          if (g && g.status !== "dropped" && typeof g.objective === "string" && typeof g.status === "string") {
            const count = (n: number) => Math.max(0, Math.floor(n));
            goal = { objective: cut(g.objective, 400), status: g.status, tokensUsed: count(g.tokensUsed), timeUsedSeconds: count(g.timeUsedSeconds), ...(g.tokenBudget === undefined ? {} : { tokenBudget: count(g.tokenBudget) }) };
          }
          return total || goal ? { phases, goal, truncated } : null;
        } catch (e) { log("progress state failed: " + e); return null; }
      };
      const recompute = () => {
        try {
          const sess = mainSession();
          contextKey = modelKey();
          if (!sess || typeof contextRuntime?.computeSessionContextBreakdown !== "function") { contextCache = null; return; }
          const b = contextRuntime.computeSessionContextBreakdown(sess, { snapcompactSavings: true });
          if (!b || !(b.contextWindow > 0)) { contextCache = null; return; }
          let anchored = false;
          try { anchored = !!sess.getContextBreakdown?.()?.anchored; } catch {}
          const saved = b.snapcompact?.savedTokens;
          contextCache = {
            model: b.model?.name ?? b.model?.id ?? null,
            contextWindow: b.contextWindow, usedTokens: b.usedTokens, anchored,
            categories: (b.categories ?? []).map((c: any) => ({ id: c.id, label: c.label, tokens: c.tokens })),
            autoCompactBuffer: b.autoCompactBufferTokens ?? 0, freeTokens: b.freeTokens ?? 0,
            thresholdTokens: b.thresholdTokens ?? null,
            snapcompactSaved: typeof saved === "number" && saved > 0 ? saved : null,
            tools: perToolTokens(sess).map(([name, tokens]) => ({ name, tokens })),
            skills: Array.isArray(sess.skills) ? sess.skills.length : 0,
            computedAt: Date.now(),
          };
        } catch (e) { log("context compute failed: " + e); contextCache = null; }
        finally { schedule(); }
      };
      // Main-session work ended (agent_end, turn_end, session_compact, session_switch; also model_select, harmless).
      const workEnded = () => { trimTouch(); recompute(); };

      const unreadOf = (id: string): number | null => {
        try {
          const n = hubRuntime?.irc?.unreadCount?.(id);
          return typeof n === "number" && Number.isFinite(n) && n >= 0 ? Math.floor(n) : null;
        } catch { return null; }
      };
      const browserPages = () => {
        try {
          return browser?.browserPages(id => { const ref = registry.get(id); return ref && ref.kind !== "main" ? ref.displayName || id : null; }) ?? [];
        } catch (e) { log("browser pages failed: " + e); return []; }
      };
      const snapshot = () => {
        const root = rootFile();
        const pages = browserPages();
        let agents: any[] = [];
        try {
          // The registry is process-global and keeps agents of earlier sessions (/new, /resume): scope to the current root like the Hub.
          agents = registry.list()
            .filter((r: any) => r.kind !== "main" && r.sessionFile && root && sessionFileBelongsToRoot(r.sessionFile, root))
            .map((r: any) => ({
              id: r.id, name: r.displayName, kind: r.kind, parent: r.parentId ?? null, status: r.status, // running|idle|parked|aborted
              activity: r.activity ?? null, live: !!r.session, streaming: r.session?.isStreaming ?? null,
              createdAt: r.createdAt, lastActivity: r.lastActivity, sessionFile: r.sessionFile,
              model: r.history?.resolvedModel ?? null,
              unread: unreadOf(r.id),
            }));
        } catch (e) { log("snapshot failed: " + e); }
        return { t: "agents", pid: process.pid, sessionFile: root, mainIdle: mainIdle(), leaf: mainLeaf(), tail: mainTail(), agents, context: contextCache, model: mainModel(), account: mainAccount(), progress: mainProgress(), pendingUi: [...pendingUi.values()].map(p => p.summary), ...(pages.length ? { browserPages: pages } : {}), ...(steersAside() ? { steerAside: true } : {}) };
      };
      let lastSnapshot = "";
      const push = (m: unknown) => {
        if (!clients.size) return;
        let l: string; try { l = JSON.stringify(m) + "\n"; } catch { return; }
        if (l === lastSnapshot) return;
        lastSnapshot = l;
        for (const c of clients) if (c.data.snapshots) write(c, l, true);
      };
      const schedule = () => { if (pending) return; pending = setTimeout(() => { pending = undefined; push(snapshot()); }, 50); };

      // ---- structured UI requests: omp's dialogs (ask, approvals, select/confirm/input/editor, formDialog) raced against a remote answer ----
      // `ctx.ui` is one object shared by the TUI and the tools, so wrapping its members in place sees every request an extension or tool
      // makes. omp also opens dialogs of its own straight on the TUI controller (cfg:// approvals, tool feedback, plan-reserve confirm), so
      // the controller's dialog methods are wrapped too (`wrapController`). The original (TUI) call and the remote answer race; the loser is
      // aborted through the merged signal, so a phone answer closes the TUI dialog.
      // Internal omp API: a `ctx.ui` member that is not a function is skipped and `uiHook` stays false (the gateway then lists no requests).
      // `formDialog` (omp >= 18.18, the html `ask`) is optional: when absent it is neither wrapped nor counted. So is
      // `declinableFormDialog` (omp >= 19.4.1, MCP elicitations): a form that can also be refused (`"decline"`).
      type SearchOption = { label: string; description?: string };
      type SearchItem = SearchOption & { value: unknown };
      type SearchState = { items: SearchItem[]; run: (query: string, more: boolean) => void };
      type PlanAnswer = { revision?: number; index?: number; feedback?: string };
      type PendingEntry = { summary: any; resolve: (v: any) => void; form?: any; search?: SearchState; plan?: (value: PlanAnswer | null) => Promise<boolean> };
      const uiState = (G.__ompdeckUi ??= { pending: new Map<number, PendingEntry>(), seq: 0, hook: false, dialogs: 0, nesting: 0, parkHooks: new WeakSet<object>(), onChange: () => {} });
      const pendingUi: Map<number, PendingEntry> = uiState.pending;
      uiState.onChange = schedule;
      let planId: number | undefined;
      let planKey = "";
      let planVersion = 0;
      let updatedPlan: { id: string; body: string } | undefined;
      const syncPlan = (ctx: ExtensionContext) => {
        const request = ctx.getPendingPlanReview?.();
        if (updatedPlan?.id !== request?.reviewId) updatedPlan = undefined;
        const body = updatedPlan?.body ?? request?.planContent;
        if (!readPlan || !request || typeof ctx.resolvePlanReview !== "function" || typeof body !== "string"
          || Buffer.byteLength(body) > MAX_MOVED_TEXT) {
          if (planId !== undefined) { pendingUi.delete(planId); planId = undefined; planKey = ""; schedule(); }
          return;
        }
        const options = request.options.filter((o) => !o.disabled && o.id !== "save");
        const key = JSON.stringify([request.reviewId, body, options]);
        if (planKey === key) return;
        planKey = key;
        const id = planId ??= ++uiState.seq;
        const revision = ++planVersion;
        const refine = options.findIndex((o) => o.id === "refine");
        pendingUi.set(id, {
          summary: {
            id, kind: "select", internal: true, title: str(request.title) ?? "Plan review",
            message: body, options: options.map((o) => ({ label: str(o.label) ?? "" })),
            extension: { kind: "plan", revision, refine: refine === -1 ? null : refine },
          },
          resolve: () => {},
          plan: async (value) => {
            if (!readPlan || value?.revision !== revision || value.index === undefined) return false;
            const choice = options[value.index]?.id;
            if (!choice) return false;
            const sm = ctx.sessionManager;
            const latest = await readPlan(request.planFilePath, {
              localProtocolOptions: { getArtifactsDir: () => sm.getArtifactsDir(), getSessionId: () => sm.getSessionId() },
              cwd: sm.getCwd(),
            });
            if (ctx.getPendingPlanReview()?.reviewId !== request.reviewId || latest === null || pendingUi.get(id)?.summary.extension.revision !== revision) return false;
            if (latest !== body) updatedPlan = { id: request.reviewId, body: latest };
            syncPlan(ctx);
            if (pendingUi.get(id)?.summary.extension.revision !== revision) return false;
            if (!ctx.resolvePlanReview(request.reviewId, choice, { feedback: value.feedback ?? undefined })) return false;
            pendingUi.delete(id);
            planId = undefined;
            planKey = "";
            schedule();
            return true;
          },
        });
        schedule();
      };
      // formDialog(html, opts): the parsed form stays with the entry (option values and validation never leave the extension).
      // A `<booldeck>` form (omp >= 19.4) lists its yes/no cards too; omp draws such a form as a deck of only its cards.
      const FORM_CAPS = { sections: 20, blocks: 60, fields: 40, cards: 40, options: 100, items: 50, rows: 50, cols: 10 };
      const summarizeForm = (a: any[]): { summary: any; form: any } => {
        if (!formLib) throw new Error("html-form API unavailable");
        if (typeof a[0] !== "string") throw new Error("formDialog html is not a string");
        const form = formLib.parseHtmlForm(a[0]);
        const questions: Map<any, string> = formLib.fieldQuestions(form);
        const o = a[1];
        const timeoutMs = typeof o?.timeout === "number" && Number.isFinite(o.timeout) && o.timeout > 0 ? Math.round(o.timeout) : undefined;
        const spans = (l: any) => (Array.isArray(l) ? l : []).map((s: any) => s.style ? { text: str(s.text) ?? "", style: s.style } : { text: str(s.text) ?? "" });
        const fields = form.fields.slice(0, FORM_CAPS.fields);
        const index = new Map<any, number>(fields.map((f: any, i: number) => [f, i]));
        const block = (b: any): any => {
          switch (b.kind) {
            case "text": return { kind: "text", spans: spans(b.spans), heading: !!b.heading };
            case "list": return { kind: "list", items: b.items.slice(0, FORM_CAPS.items).map(spans), ordered: !!b.ordered };
            case "pre": return { kind: "pre", text: str(b.text) ?? "" };
            case "table": return { kind: "table", rows: b.rows.slice(0, FORM_CAPS.rows).map((r: any) => r.slice(0, FORM_CAPS.cols).map(spans)), headerRows: b.headerRows };
            case "image": case "svg": return { kind: "image", alt: str(b.alt) ?? "" };
            case "mermaid": return { kind: "pre", text: str(b.source) ?? "" };
            case "field": return index.has(b.field) ? { kind: "field", field: index.get(b.field) } : undefined;
            default: return undefined;
          }
        };
        const field = (f: any): any => {
          const base = { kind: f.kind, name: str(f.name) ?? "", question: str(questions.get(f)) ?? "", label: spans(f.label), required: !!f.required };
          if (f.kind === "choice") {
            return { ...base, multi: !!f.multi, select: !!f.select, other: !!f.other,
              options: f.options.slice(0, FORM_CAPS.options).map((x: any) => ({ label: spans(x.label), checked: !!x.checked, disabled: !!x.disabled })) };
          }
          return { ...base, type: str(f.type) ?? "text", multiline: !!f.multiline, value: str(f.value) ?? "", placeholder: str(f.placeholder) ?? "",
            min: f.min, max: f.max, pattern: str(f.pattern), minLength: f.minLength, maxLength: f.maxLength, rows: f.rows };
        };
        const sections = form.sections.slice(0, FORM_CAPS.sections).map((s: any) => ({
          title: spans(s.title), blocks: s.blocks.slice(0, FORM_CAPS.blocks).map(block).filter((b: any) => b),
        }));
        const cardQuestion = typeof formLib.cardQuestion === "function" ? formLib.cardQuestion : () => "";
        const cards = (Array.isArray(form.cards) ? form.cards : []).slice(0, FORM_CAPS.cards).map((c: any) => ({
          name: str(c.name) ?? "", question: str(cardQuestion(c)) ?? "", yes: str(c.yes) ?? "Yes", no: str(c.no) ?? "No",
          blocks: (Array.isArray(c.blocks) ? c.blocks : []).slice(0, FORM_CAPS.blocks).map(block).filter((b: any) => b),
        }));
        return { summary: { kind: "form", title: "Ask", timeoutMs,
          ...(richForms ? { extension: { kind: "rich_form" } } : {}), form: { sections, fields: fields.map(field), cards } }, form };
      };
      // A phone answer `{fields:[{checked,other}|{text}], cards:[true|false|null]}` -> omp's `{data}`, validated with omp's own
      // `fieldError`. A card answers `true` (its yes side) or `false`; `null` skips it (omp then submits nothing for it).
      const formAnswer = (form: any, listed: number, listedCards: number, value: any): { ok: true; value: any } | { ok: false; error: string } => {
        const bad = { ok: false as const, error: "bad form answer" };
        if (!formLib || !Array.isArray(value?.fields) || value.fields.length !== listed) return bad;
        const verdicts = value.cards ?? [];
        if (!Array.isArray(verdicts) || verdicts.length !== listedCards || !verdicts.every((v: any) => v === true || v === false || v === null)) return bad;
        const questions: Map<any, string> = formLib.fieldQuestions(form);
        const data: Record<string, any> = formLib.defaultFormData(form);
        const images = new Map<string, ImageContent[]>();
        const notes: Array<{ name: string; question: string; option: string; text: string; value?: string; unchosen?: true }> = [];
        const attachments = new Map<number, ImageContent[]>();
        let bytesLeft = 16 * 1024 * 1024;
        if (value.notes !== undefined || value.images !== undefined) {
          if (!richForms || !Array.isArray(value.notes) || !Array.isArray(value.images)) return bad;
          try {
            for (const { field, uploads } of value.images) {
              const parts: ImageContent[] = [];
              for (const filename of uploads) {
                const fd = fs.openSync(filename, fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0));
                try {
                  const info = fs.fstatSync(fd);
                  if (!info.isFile() || info.size < 12 || info.size > bytesLeft) throw new Error("invalid image size");
                  const bytes = fs.readFileSync(fd);
                  if (bytes.length !== info.size) throw new Error("image changed while reading");
                  bytesLeft -= bytes.length;
                  const mimeType = bytes.subarray(0, 8).equals(Buffer.from([137, 80, 78, 71, 13, 10, 26, 10])) ? "image/png"
                    : bytes[0] === 255 && bytes[1] === 216 && bytes[2] === 255 ? "image/jpeg"
                    : /^(GIF87a|GIF89a)$/.test(bytes.toString("ascii", 0, 6)) ? "image/gif"
                    : bytes.toString("ascii", 0, 4) === "RIFF" && bytes.toString("ascii", 8, 12) === "WEBP" ? "image/webp" : undefined;
                  if (!mimeType) throw new Error("invalid image format");
                  parts.push({ type: "image", mimeType, data: bytes.toString("base64") });
                } finally { fs.closeSync(fd); }
              }
              if (parts.length) attachments.set(field, parts);
            }
          } catch { return { ok: false, error: "Could not read answer images (PNG, JPEG, GIF or WebP; 16 MiB total)." }; }
        }
        const withImages = (text: string, parts?: ImageContent[]): string =>
          parts ? `${text}${text ? "\n" : ""}${parts.map((_, i) => `[Image #${i + 1}]`).join(" ")}` : text;
        for (let i = 0; i < listed; i++) {
          const f = form.fields[i], a = value.fields[i];
          let v: any;
          const parts = attachments.get(i);
          if (f.kind === "choice") {
            if (!Array.isArray(a?.checked) || !a.checked.every((n: any) => Number.isInteger(n) && n >= 0)) return bad;
            if (a.other !== undefined && a.other !== null && typeof a.other !== "string") return bad;
            v = formLib.choiceValue(f, new Set<number>(a.checked), a.other === undefined || a.other === null ? undefined : withImages(a.other, parts));
          } else {
            if (typeof a?.text !== "string") return bad;
            v = formLib.textValue(f, withImages(a.text, parts));
          }
          if (!f.name) continue;
          if (parts) images.set(f.name, parts);
          if (v === undefined) delete data[f.name]; else data[f.name] = v;
        }
        for (let i = 0; i < listedCards; i++) {
          const name = form.cards[i]?.name;
          if (name && verdicts[i] !== null) data[name] = verdicts[i];
        }
        for (const f of form.fields) {
          if (!f.name) continue;
          const err = formLib.fieldError(f, data[f.name]);
          if (err) return { ok: false, error: `${questions.get(f) ?? f.name}: ${err}` };
        }
        const ordered = (value.notes ?? []).slice().sort((a: any, b: any) => a.field - b.field || a.option - b.option);
        for (const { field, option, text } of ordered) {
          const f = form.fields[field], o = f?.options?.[option];
          if (typeof text !== "string" || !o || o.disabled) return bad;
          if (!text.trim()) continue;
          const chosen = value.fields[field].checked.includes(option);
          notes.push({ name: f.name, question: questions.get(f) ?? f.name, option: formLib.spansText(o.label),
            ...(chosen ? { value: o.value } : { unchosen: true }), text });
        }
        return { ok: true, value: { data, ...(notes.length ? { notes } : {}), ...(images.size ? { images } : {}) } };
      };
      const str = (v: any, max = 16384): string | undefined => typeof v === "string" ? (v.length > max ? v.slice(0, max) : v) : undefined;
      const opt = (o: any) => {
        const label = str(typeof o === "string" ? o : o?.label); if (label === undefined) return undefined;
        const description = typeof o === "object" ? str(o?.description) : undefined;
        return description === undefined ? { label } : { label, description };
      };
      const opts = (list: any) => (Array.isArray(list) ? list : []).slice(0, 100).map(opt).filter((o: any) => o);
      const summarize = (kind: string, a: any[]): any => {
        const o = a[kind === "askDialog" || kind === "approve" ? 1 : 2];
        const timeoutMs = typeof o?.timeout === "number" && Number.isFinite(o.timeout) && o.timeout > 0 ? Math.round(o.timeout) : undefined;
        switch (kind) {
          case "select": return { kind: "select", title: str(a[0]) ?? "", options: opts(a[1]), multi: o?.selectionMarker === "checkbox", initial: Number.isInteger(o?.initialIndex) ? o.initialIndex : undefined, timeoutMs };
          case "confirm": return { kind: "confirm", title: str(a[0]) ?? "", message: str(a[1]), timeoutMs };
          case "input": return { kind: "input", title: str(a[0]) ?? "", message: str(a[1]), timeoutMs };
          case "editor": return { kind: "editor", title: str(a[0]) ?? "", prefill: str(a[1], 65536), timeoutMs };
          case "askDialog": return {
            kind: "ask", title: "Ask", timeoutMs,
            questions: (Array.isArray(a[0]) ? a[0] : []).slice(0, 20).map((q: any) => ({
              id: String(q?.id ?? ""), question: str(q?.question) ?? "", header: str(q?.header), options: opts(q?.options), multi: !!q?.multi,
              recommended: Number.isInteger(q?.recommended) ? q.recommended : undefined,
            })),
          };
          default: { // approve
            const p = a[0] ?? {};
            return {
              kind: "approve", title: "Approval", timeoutMs,
              approve: {
                full: str(p.full) ?? "", compact: str(p.compact) ?? "", command: str(p.shellCommand, 65536), session: str(p.session),
                grants: (Array.isArray(p.grants) ? p.grants : []).slice(0, 20).map((g: any) => ({ scope: String(g?.scope ?? ""), label: str(g?.label) ?? "", alwaysLabel: str(g?.alwaysLabel) ?? "" })),
              },
            };
          }
        }
      };
      // One dialog: listed in `pendingUi` until the TUI or the remote answer settles it. `kind` names the `ctx.ui` member
      // (`summarize`), `at` the argument index of its options (the abort signal goes there). `internal`: omp opened it on the
      // controller itself, not through `ctx.ui` (the gateway never forwards those to an orchestrating agent).
      const hookDialog = (self: any, orig: (...a: any[]) => any, kind: string, at: number, args: any[], internal: boolean): Promise<any> => {
        const id = ++uiState.seq, ac = new AbortController();
        const call = args.slice();
        while (call.length <= at) call.push(undefined);
        const o = { ...(call[at] ?? {}) };
        o.signal = o.signal ? AbortSignal.any([o.signal, ac.signal]) : ac.signal;
        call[at] = o;
        const { promise: remoteP, resolve: remote } = Promise.withResolvers<any>();
        try {
          const flag = { ...(internal ? { internal: true } : {}), ...(kind === "declinableFormDialog" ? { declinable: true } : {}) };
          if (kind === "formDialog" || kind === "declinableFormDialog") { const f = summarizeForm(args); pendingUi.set(id, { summary: { id, ...f.summary, ...flag }, resolve: remote, form: f.form }); }
          else if (kind === "searchSelect") {
            const source = args[1];
            let task: AbortController | undefined;
            let revision = 0;
            let queryShown: string | undefined;
            let next: string | undefined;
            let remaining: SearchItem[] = [];
            const placeholder = str(source.placeholder) ?? "Search…";
            const summary = { id, kind: "select", internal: true, title: str(args[0]) ?? "", options: [] as SearchOption[],
              extension: { kind: "search", query: "", revision: 0, more: false, error: null as string | null, placeholder, loading: false } };
            const update = (query: string, items: SearchItem[], error: string | null, loading = false) => {
              summary.options = items.map(({ label, description }) => ({ label: str(label) ?? "", description: str(description) }));
              summary.extension = { kind: "search", query, revision, more: remaining.length > 0 || next !== undefined, error, placeholder, loading };
              uiState.onChange();
            };
            const search: SearchState = {
              items: [],
              run(query, more) {
                if (more && (query !== queryShown || (!remaining.length && next === undefined))) return;
                task?.abort();
                task = new AbortController();
                const signal = AbortSignal.any([task.signal, o.signal]);
                ++revision;
                if (more && remaining.length) {
                  search.items = remaining.splice(0, 50); // deck-remote MAX_UI_OPTIONS
                  update(query, search.items, null);
                  return;
                }
                const cursor = more ? next : undefined;
                const trimmed = query.trim();
                const effective = trimmed.length >= (source.minQueryLength ?? 1) ? trimmed : "";
                next = undefined;
                remaining = [];
                search.items = [];
                queryShown = query;
                update(query, [], null, true);
                void Promise.resolve().then(async () => {
                  if (signal.aborted) return;
                  const direct: SearchItem[] = cursor === undefined ? source.direct?.(trimmed) ?? [] : [];
                  const page: { items: SearchItem[]; next?: string } = await source.search(effective, cursor, signal);
                  if (signal.aborted) return;
                  remaining = [...direct, ...page.items].filter((item) => typeof item?.label === "string");
                  search.items = remaining.splice(0, 50);
                  next = typeof page.next === "string" ? page.next : undefined;
                  update(query, search.items, null);
                }).catch((error: unknown) => {
                  if (!signal.aborted) update(query, [], str(error instanceof Error ? error.message : undefined) ?? "Search failed");
                });
              },
            };
            pendingUi.set(id, { summary, resolve: remote, search });
          } else pendingUi.set(id, { summary: { id, ...summarize(kind, args), ...flag }, resolve: remote });
        } catch (e) { log("ui summarize failed: " + e); }
        uiState.onChange();
        uiState.dialogs++;
        // A `ctx.ui` member reaches the controller method it delegates to (and `showHookConfirm` reaches `showHookSelector`)
        // synchronously inside this call: `nesting` keeps those wrappers from listing the same dialog twice.
        let local: Promise<any>;
        uiState.nesting++;
        try { local = Promise.resolve(orig.apply(self, call)); } catch (e) { local = Promise.reject(e); } finally { uiState.nesting--; }
        return Promise.race([local, remoteP]).finally(() => {
          uiState.dialogs--;
          pendingUi.delete(id); ac.abort(); uiState.onChange();
        });
      };
      // The TUI controller's dialog methods: [method, `summarize` kind, options index]. `showHookSelector` also serves
      // `showCollabAwareSelector` (ctx.ui `select`); `showAskDialog`/`showFormDialog`/`showDeclinableFormDialog`/
      // `showCollabAwareApproval` back `askDialog`/`formDialog`/`declinableFormDialog`/`approve`. Wrapped once per process on
      // the prototype; a missing method is logged and skipped (`ctx.ui` keeps its own hook).
      const CONTROLLER_DIALOGS: [string, string, number][] = [
        ["showHookSelector", "select", 2], ["showHookConfirm", "confirm", 2], ["showHookInput", "input", 2], ["showHookEditor", "editor", 2],
        ["showAskDialog", "askDialog", 1], ["showCollabAwareApproval", "approve", 1], ["showFormDialog", "formDialog", 1],
        ["showDeclinableFormDialog", "declinableFormDialog", 1],
        ["showSearchSelector", "searchSelect", 2],
      ];
      const MARK = Symbol.for("ompdeck.wrapped");
      const USER_ONLY = Symbol.for("ompdeck.userOnly"); // option of our own `ctx.ui` dialogs: listed as `internal`
      const wrapController = () => {
        if (!uiProto || Object.hasOwn(uiProto, MARK)) return;
        uiProto[MARK] = true;
        for (const [m, kind, at] of CONTROLLER_DIALOGS) {
          const orig = uiProto[m];
          if (typeof orig !== "function") { log(`controller ${m} is not a function: not hooked`); continue; }
          uiProto[m] = function (this: any, ...args: any[]) {
            return uiState.nesting > 0 ? orig.apply(this, args) : hookDialog(this, orig, kind, at, args, true);
          };
        }
      };
      const wrapUi = (view: any) => {
        if (!view || typeof view !== "object") return;
        wrapController();
        // omp >= 19.3 hands each extension its own view `Object.create(hostUi, { setWidget })`: a member set on the view only
        // shadows the extension's own calls, and the dialogs tools open (ask, approvals) would bypass the hook. Wrap the
        // object that owns the dialog members (through omp's user-wait proxy, which writes to and reads from its target at
        // call time, so the tools' own proxy of the same host sees the wrappers).
        let ui = view;
        for (let t = view; t && t !== Object.prototype; t = Object.getPrototypeOf(t)) {
          if (Object.hasOwn(t, "select")) { ui = t; break; }
        }
        if (ui[MARK]) { if (uiState.hook) uiState.parkHooks.add(view); return; } // wrapped by an earlier start() of this process; its closures share `uiState`
        ui[MARK] = true;
        const sigAt: Record<string, number> = { select: 2, confirm: 2, input: 2, editor: 2, askDialog: 1, approve: 1 };
        let wrapped = 0;
        const members = Object.entries(sigAt);
        for (const m of ["formDialog", "declinableFormDialog"]) if (typeof ui[m] === "function") members.push([m, 1]); // optional: never counted in `wrapped`
        if (typeof ui.searchSelect === "function") members.push(["searchSelect", 2]);
        for (const [m, at] of members) {
          const orig = ui[m];
          if (typeof orig !== "function") { log(`ui.${m} is not a function: not hooked`); continue; }
          ui[m] = (...args: any[]) => hookDialog(ui, orig, m, at, args, args[at]?.[USER_ONLY] === true);
          if (m in sigAt) wrapped++;
        }
        // A partial wrap would hide the requests of the skipped members, so only a complete one reports a hook.
        uiState.hook = wrapped === Object.keys(sigAt).length;
        // Custom extension modals cannot be answered remotely, but must still veto parking.
        const custom = ui.custom;
        if (uiState.hook && typeof custom === "function") {
          ui.custom = async (...args: unknown[]) => {
            uiState.dialogs++;
            try { return await custom.apply(ui, args); }
            finally { uiState.dialogs--; }
          };
          uiState.parkHooks.add(ui);
          uiState.parkHooks.add(view);
        }
      };

      // fork_at: omp's AgentSession.#zr: a cut at a tool-calling assistant (or inside its batch) extends over the matching toolResults so no call is left unpaired.
      function forkCut(sm: any, id: string): string {
        const answered = new Set<string>();
        let assistant: any;
        const branch: any[] = sm.getBranch(id);
        for (let i = branch.length - 1; i >= 0; i--) {
          const e = branch[i];
          if (e.type !== "message") continue;
          if (e.message.role === "toolResult") { answered.add(e.message.toolCallId); continue; }
          if (e.message.role === "assistant") assistant = e.message;
          break;
        }
        const pending = new Set<string>();
        for (const b of assistant?.content ?? []) if (b.type === "toolCall" && !answered.has(b.id)) pending.add(b.id);
        let cut = id, cur = id;
        while (pending.size > 0) {
          const kids: any[] = sm.getChildren(cur);
          const hit = kids.findLast((k: any) => k.type === "message" && k.message.role === "toolResult" && pending.has(k.message.toolCallId));
          if (hit) { pending.delete(hit.message.toolCallId); cut = cur = hit.id; continue; }
          if (kids.length !== 1 || kids[0].type === "message") break;
          cur = kids[0].id;
        }
        return cut;
      }

      const sameRoot = (cmd: any): boolean => { const want = rootFile(); return typeof cmd.root === "string" && !!want && cmd.root === want; };
      const commandContext = (): any => registry.get("Main")?.session?.extensionRunner?.createCommandContext?.();
      type MovedDraft = { editorText: string; editorImages: number; editorBlobs?: string[][] };
      const restoreMovedDraft = (moved: { editorText?: string; editorRichText?: readonly unknown[]; editorImages?: unknown[] }) => {
        if (String(mainCtx.ui?.getEditorText?.() ?? "").trim()) return;
        const images = moved.editorImages ?? [];
        if (moved.editorText === undefined && moved.editorRichText === undefined && !images.length) return;
        const composer: DraftComposer | undefined = G.__ompdeckComposers?.get(mainSession());
        if (composer?.pendingImages.length) return;
        if (moved.editorRichText && composer?.setRichText) composer.setRichText(moved.editorRichText, images);
        else if (composer?.setDraft) composer.setDraft(moved.editorText ?? "", images);
        else if (!images.length && moved.editorText) mainCtx.ui?.setEditorText?.(moved.editorText);
      };
      const movedDraft = (text: string, images: readonly unknown[]): MovedDraft | undefined => {
        const editorText = withoutAttachmentMarkers(text, images.length);
        if (Buffer.byteLength(editorText) > MAX_MOVED_TEXT) return;
        const editorBlobs: string[][] = [];
        const digest = (data: string | Buffer) => crypto.createHash("sha256").update(data).digest("hex");
        for (const image of images.slice(0, 8)) {
          if (!object(image) || image.type !== "image" || typeof image.data !== "string") continue;
          const { data } = image;
          // The existing blob endpoint caps raster bytes at 20 MiB.
          if (data.length > Math.ceil(20 * 1024 * 1024 / 3) * 4) continue;
          const primary = digest(data).slice(0, 16);
          // omp can inflate on-disk blob references before returning the draft. The
          // blob endpoint still checks that the selected session names either id.
          editorBlobs.push(data.startsWith("blob:sha256:") ? [primary] :
            [primary, digest(`blob:sha256:${digest(Buffer.from(data, "base64"))}`).slice(0, 16)]);
        }
        return { editorText, editorImages: images.length, ...(editorBlobs.length ? { editorBlobs } : {}) };
      };
      // Redraws omp's transcript after a session-level tree move (the command context does the drawing, but only for moves it
      // makes itself). A move that appended an entry (branch summary, re-answered ask) leaves the leaf on the file's last entry:
      // reload rebuilds the screen from it. A bare move is in memory only: undo it and replay it through the command context.
      async function redraw(oldLeaf: string | null, id: string, moved: any): Promise<void> {
        const cc = commandContext();
        if (moved?.summaryEntry || moved?.askReanswerCommitted) {
          if (typeof cc?.reload !== "function") throw new Error("redraw unavailable");
          await cc.reload();
          restoreMovedDraft(moved);
        } else {
          if (oldLeaf === null || typeof mainCtx.sessionManager.branch !== "function") throw new Error("redraw unavailable");
          mainCtx.sessionManager.branch(oldLeaf);
          await cc.navigateTree(id, { summarize: false });
        }
      }
      // == the /tree selector's "re-answer ask": omp's own ask dialog opens in the tab; the new answer becomes a sibling result
      // and the turn resumes. Resolves once that happened (or the dialog was cancelled), however long the user takes.
      async function reanswerAsk(cmd: any): Promise<any> {
        if (!sameRoot(cmd)) return { ok: false, error: "session changed" };
        if (mainIdle() !== true) return { ok: false, error: "busy" };
        const sm = mainCtx.sessionManager;
        const sess = mainSession();
        const id = String(cmd.entryId ?? "");
        const entry = sm.getEntry?.(id);
        if (!entry) return { ok: false, error: "no such entry" };
        if (entry.type !== "message" || entry.message?.role !== "toolResult" || entry.message?.toolName !== "ask") return { ok: false, error: "not an ask result" };
        if (typeof sess?.navigateTree !== "function" || typeof sess.buildAskReanswerContext !== "function") return { ok: false, error: "re-answering unavailable" };
        let AskTool: any, ToolAbortError: any;
        try {
          ({ AskTool } = await import("@oh-my-pi/pi-coding-agent/tools/ask"));
          ({ ToolAbortError } = await import("@oh-my-pi/pi-coding-agent/tools/tool-errors"));
        } catch (e) { log("ask import failed: " + e); return { ok: false, error: "re-answering unavailable" }; }
        const oldLeaf = mainLeaf();
        const probe = await sess.navigateTree(id, { allowAskReopen: true, requireIdle: true });
        if (probe?.cancelled) return { ok: false, error: "navigation cancelled" };
        if (!probe?.reopenAsk) {
          // omp could not recover the original questions and made the plain leaf move onto the result.
          await redraw(oldLeaf, id, probe);
          schedule();
          return { ok: true, leaf: mainLeaf(), tail: mainTail(), message: "The original questions are unavailable: moved to the answer instead." };
        }
        const toolSession = { cwd: sm.getCwd(), hasUI: true, settings: sess.settings, getSessionFile: () => sm.getSessionFile() ?? null, getSessionSpawns: () => null, getPlanModeState: () => sess.getPlanModeState?.() };
        let answer: any;
        try {
          // omp >= 18.18 recovers the html form; older omp the question list.
          const params = typeof probe.reopenAsk.html === "string" ? { html: probe.reopenAsk.html } : { questions: probe.reopenAsk.questions };
          answer = await new AskTool(toolSession).execute("tree-reanswer", params, undefined, undefined, sess.buildAskReanswerContext(mainCtx.ui));
        } catch (e: any) {
          if (e instanceof ToolAbortError) return { ok: false, error: "cancelled" };
          throw e;
        }
        if (answer?.details?.chatRedirect) return { ok: false, error: "Chat about this is not available when re-answering from the tree" };
        const done = await sess.navigateTree(id, { allowAskReopen: true, reanswerAskResult: answer, requireIdle: true });
        if (done?.cancelled) return { ok: false, error: "navigation cancelled" };
        await redraw(oldLeaf, id, done);
        const leaf = mainLeaf(), tail = mainTail();
        if (done.askReanswerCommitted) sess.resumeAfterAskReanswer();
        schedule();
        return { ok: true, leaf, tail };
      }
      // == `/advisor configure`: read or save one WATCHDOG.yml, then apply the merged roster to the running session.
      async function advisorConfig(cmd: any): Promise<any> {
        if (typeof cmd.root === "string" && !sameRoot(cmd)) return { ok: false, error: "session changed" };
        const scope = cmd.scope === "user" ? "user" : cmd.scope === "project" ? "project" : null;
        if (!scope) return { ok: false, error: "unknown scope" };
        let adv: any;
        try { adv = await import("./ompdeck-advisor.ts"); } catch (e) { log("advisor module failed: " + e); return { ok: false, error: "advisor configuration unavailable" }; }
        const dirs = adv.dirsFor(mainCtx.sessionManager.getCwd());
        const file = adv.resolveEditPath(scope, dirs);
        if (cmd.doc === null || cmd.doc === undefined) return { ok: true, value: { path: file, doc: await adv.loadDoc(file) } };
        const doc = cmd.doc;
        if (typeof doc !== "object" || !Array.isArray(doc.advisors)) return { ok: false, error: "doc.advisors must be a list" };
        const removed = await adv.saveDoc(file, doc);
        let active: number | null = null;
        const sess = mainSession();
        if (typeof sess?.applyAdvisorConfigs === "function") {
          const found = await adv.discover(mainCtx.sessionManager.getCwd(), dirs.agentDir);
          active = sess.applyAdvisorConfigs(found.advisors, found.sharedInstructions, found.sharedMaxNotesPerUpdate);
        }
        schedule();
        const what = removed ? `Removed ${scope} WATCHDOG.yml` : `Saved ${scope} WATCHDOG.yml`;
        return { ok: true, value: { path: file, doc: await adv.loadDoc(file), removed, active }, message: active === null ? what : `${what} — ${active} advisor${active === 1 ? "" : "s"} active.` };
      }
      // == omp's task mode of the model picker: the Task subagent model, layered onto the runtime settings (never persisted).
      async function taskModelOverride(cmd: any): Promise<any> {
        if (typeof cmd.root === "string" && !sameRoot(cmd)) return { ok: false, error: "session changed" };
        const sess = mainSession();
        if (!sess?.settings) return { ok: false, error: "settings unavailable" };
        let task: any;
        try { task = await import("@oh-my-pi/pi-coding-agent/task/settings"); } catch (e) { log("task settings failed: " + e); return { ok: false, error: "task model override unavailable" }; }
        const setting = task.cfgTaskAgentModelOverrides;
        if (typeof cmd.model === "string" && cmd.model) {
          if (!/^[^/\s]+\/\S+$/.test(cmd.model)) return { ok: false, error: "model must be provider/id" };
          setting.override(sess.settings, { ...setting.get(sess.settings), task: cmd.model });
        } else {
          setting.override(sess.settings, undefined); // drop the runtime layer: the configured value applies again
        }
        const now = setting.get(sess.settings)?.task;
        return { ok: true, value: Array.isArray(now) ? now[0] ?? null : now ?? null };
      }

      // omp never forwards model_changed / thinking_level_changed to extensions: after a change, refresh the cached context
      // breakdown (it is keyed by model) and push a snapshot ourselves.
      const refreshNow = () => { try { recompute(); } catch {} try { push(snapshot()); } catch {} };
      // == TUI `/switch <selector>` (builtin-modes.ts + selector-controller.ts switchSessionModel/#applySessionModel), minus the UI
      // notice. Older selectors compact first; newer sessions own maintenance on the next prompt.
      // Both routes lean on omp internals: anything missing or unexpected answers "unsupported" before changing anything,
      // so the gateway falls back to the typed /switch / /effort.
      const UNSUPPORTED = { ok: false, error: "unsupported" };
      // Only on picker open. Do not stream the model registry or account data in snapshots.
      async function pickerInfo(): Promise<any> {
        const sess = mainSession();
        if (!sess?.settings?.getModelRoles) return UNSUPPORTED;
        const roles = sess.settings.getModelRoles();
        const included: string[] = [];
        const providers: Record<string, string> = Object.create(null);
        const auth = await import("@oh-my-pi/pi-catalog/compat/auth").catch(() => null);
        const catalog = await import("@oh-my-pi/pi-catalog/compat/resolve").catch(() => null);
        for (const m of sess.modelRegistry.getAvailable()) {
          if (typeof m.provider !== "string" || typeof m.id !== "string") continue;
          providers[m.provider] ??= auth?.providerDisplayName?.(m.provider) || m.provider;
          if ((m.pricingStatus ?? catalog?.resolveCatalogAxis?.(m, "pricingStatus")) === "included") {
            included.push(`${m.provider}/${m.id}`);
          }
        }
        return { ok: true, value: { roles, preset: sess.settings.sessionModelPreset?.preset ?? null, providers, included, compactFirst: typeof sess.switchOverrunsNativeCompaction === "function" } };
      }
      async function switchModel(cmd: any): Promise<any> {
        const sess = mainSession();
        const selector = typeof cmd.selector === "string" ? cmd.selector.trim() : "";
        if (!sess || !selector) return { ok: false, error: "no model selector" };
        let resolver: any;
        try { resolver = await import("@oh-my-pi/pi-coding-agent/config/model-resolver"); } catch (e) { log("model-resolver import failed: " + e); return UNSUPPORTED; }
        const fn = (o: any, k: string) => typeof o?.[k] === "function";
        const missing = [
          ...["resolveCliModel", "getModelMatchPreferences"].filter(k => !fn(resolver, k)).map(k => `resolver.${k}`),
          ...["setModelTemporary", "getContextUsage"].filter(k => !fn(sess, k)).map(k => `session.${k}`),
          ...["modelRegistry", "settings"].filter(k => !sess[k]).map(k => `session.${k}`),
        ];
        if (missing.length > 0) {
          log("switch_model: omp internals missing: " + missing.join(", "));
          return UNSUPPORTED;
        }
        let resolved: any, speed: string | undefined;
        try {
          const scoped = (Array.isArray(sess.scopedModels) ? sess.scopedModels : []).map((s: any) => s.model ?? s).filter(Boolean);
          const token = selector.replace(/^\^/, "");
          const split = fn(resolver, "splitCliModelSpeed")
            ? resolver.splitCliModelSpeed(token, sess.modelRegistry.getAll()) : { base: token };
          speed = split.speed;
          resolved = resolver.resolveCliModel({
            cliModel: split.base, modelRegistry: sess.modelRegistry, availableModels: scoped.length > 0 ? scoped : undefined,
            settings: sess.settings, preferences: resolver.getModelMatchPreferences(sess.settings),
          });
        } catch (e) { log("resolveCliModel failed: " + e); return UNSUPPORTED; }
        if (!resolved || typeof resolved !== "object" || !("model" in resolved)) return UNSUPPORTED;
        const model = resolved.model;
        if (!model) return { ok: false, error: `Unknown model: ${selector}` };
        if (typeof model.provider !== "string" || typeof model.id !== "string") return UNSUPPORTED;
        // Exactly selector-controller.ts switchSessionModel: `contextWindow ?? 0`, `getContextUsage()?.tokens ?? 0` (unknown
        // usage, e.g. before the first reply, counts as 0); only a present non-number value is drift.
        const window = model.contextWindow ?? 0;
        if (typeof window !== "number" || Number.isNaN(window)) return UNSUPPORTED;
        if (speed) {
          const tiers = await import("@oh-my-pi/pi-coding-agent/config/service-tier").catch(() => null);
          if (!fn(tiers, "modelSpeedError") || !fn(sess, "setModelSpeed")) return UNSUPPORTED;
          const error = tiers!.modelSpeedError(model, speed);
          if (error) return { ok: false, error };
        }
        const compactFirst = fn(sess, "switchOverrunsNativeCompaction");
        if (compactFirst || !fn(sess, "getPendingColdCompaction")) {
          let tokens: unknown;
          try { tokens = sess.getContextUsage()?.tokens ?? 0; } catch (e) { log("getContextUsage failed: " + e); return UNSUPPORTED; }
          if (typeof tokens !== "number" || Number.isNaN(tokens)) return UNSUPPORTED;
          if ((window > 0 && tokens > window) || (compactFirst && sess.switchOverrunsNativeCompaction(model))) {
            return { ok: false, error: "needs_compact" };
          }
        }
        // The level without a `:level` suffix. omp <= 18.18 `#applySessionModel` borrowed the suffix of a role naming the
        // model (`resolveTemporaryModelThinkingLevel`); omp 19.0 removed that method: it passes the suffix as is and
        // `setModelTemporary(model, undefined)` carries the session's level over, clamped to the model.
        let level: any = resolved.thinkingLevel;
        if (level === undefined && fn(sess, "resolveTemporaryModelThinkingLevel")) {
          try { level = sess.resolveTemporaryModelThinkingLevel(model); } catch (e) { log("thinking level lookup failed: " + e); return UNSUPPORTED; }
        }
        try {
          await sess.setModelTemporary(model, level);
          if (speed) sess.setModelSpeed(speed);
        } catch (e: any) { return { ok: false, error: `Model switch: ${e?.message ?? e}` }; }
        refreshNow();
        const key = `${model.provider}/${model.id}`;
        const note = `Session-only model: ${key}`;
        return { ok: true, value: { model: key, thinking: typeof sess.thinkingLevel === "string" ? sess.thinkingLevel : null }, message: resolved.warning ? `${note} (${resolved.warning})` : note };
      }
      // == TUI `/effort <level>`: resolveThinkingArgument + session.setThinkingLevel (not persisted).
      async function setEffort(cmd: any): Promise<any> {
        const sess = mainSession();
        if (!sess) return { ok: false, error: "no session" };
        let helper: any;
        try { helper = await import("@oh-my-pi/pi-coding-agent/slash-commands/helpers/effort"); } catch (e) { log("effort import failed: " + e); return UNSUPPORTED; }
        if (typeof helper?.resolveThinkingArgument !== "function" || typeof sess.setThinkingLevel !== "function") return UNSUPPORTED;
        let r: any;
        try { r = helper.resolveThinkingArgument(sess, String(cmd.level ?? "")); } catch (e) { log("resolveThinkingArgument failed: " + e); return UNSUPPORTED; }
        if (r && typeof r === "object" && r.error) return { ok: false, error: String(r.error) };
        if (!r || typeof r !== "object" || typeof r.level !== "string") return UNSUPPORTED;
        try { sess.setThinkingLevel(r.level); } catch (e: any) { return { ok: false, error: String(e?.message ?? e) }; }
        refreshNow();
        return { ok: true, value: { thinking: typeof sess.thinkingLevel === "string" ? sess.thinkingLevel : null }, message: `Thinking set to ${r.level}.` };
      }

      // == Subagent deletion (OmpDeck's "clean up" / batch delete): stop each target (and the agents nested under it) through the
      // lifecycle manager like the Hub's `x` but WITHOUT a tombstone (the ref is unregistered), then remove its files: a later
      // persisted-roster scan re-registers any transcript still on disk. Never throws: per-target failures become `skipped`.
      // Races: the awaits (abort/release) let the world move, so containment is re-checked right before any removal; with
      // `keepRunning` nothing is ever aborted and a ref that started running meanwhile stops its target (already released
      // refs keep their files, so omp's scan re-registers them). An in-flight persisted scan may re-register a just-deleted
      // id as a fileless parked ref: such ghosts are unregistered right away and again ~2 s and ~10 s later.
      const realOrNull = (p: string): string | null => { try { return fs.realpathSync(p); } catch { return null; } };
      const lstatOrNull = (p: string): fs.Stats | null => { try { return fs.lstatSync(p); } catch { return null; } };
      async function deleteAgents(cmd: any): Promise<any> {
        const root = rootFile();
        if (typeof cmd.root !== "string" || !root || cmd.root !== root) return { ok: false, error: "session changed" };
        if (!root.endsWith(".jsonl")) return { ok: false, error: "unsupported session file" };
        const keepRunning = cmd.keepRunning === true;
        const lifecycle = AgentLifecycleManager.global();
        const artifactDir = path.resolve(root).slice(0, -".jsonl".length);
        const realArtifact = realOrNull(artifactDir);
        const deleted: string[] = [];
        const skipped: { id: string; reason: string }[] = [];
        const skip = (id: string, reason: string) => { skipped.push({ id, reason }); };

        // Normalise and dedupe by resolved transcript; shallow transcripts first so an ancestor is handled before its nested agents.
        const seen = new Set<string>();
        const targets: { id: string; file: string }[] = [];
        for (const t of Array.isArray(cmd.agents) ? cmd.agents : []) {
          const id = typeof t?.id === "string" ? t.id : "";
          const raw = typeof t?.file === "string" ? t.file : "";
          // `.`/`..` or a separator in the id would make `<dir>/<id>` leave `<dir>`.
          if (!id || id === "." || id === ".." || id.includes("/") || id.includes("\\") || !raw || !path.isAbsolute(raw) || !raw.endsWith(".jsonl") || path.basename(raw) !== id + ".jsonl") { skip(id || String(t?.id ?? ""), "invalid target"); continue; }
          if (id.startsWith("__advisor")) { skip(id, "advisor"); continue; } // observability-only transcripts
          const file = path.resolve(raw);
          if (!file.startsWith(artifactDir + path.sep)) { skip(id, "outside session"); continue; }
          if (seen.has(file)) continue;
          seen.add(file);
          targets.push({ id, file });
        }
        const depth = (f: string) => f.split(path.sep).length;
        targets.sort((a, b) => depth(a.file) - depth(b.file));
        // The directory is missing (holds nothing) or really lives in the artifact dir (no symlinked component out of it).
        const contained = (d: string): boolean => {
          const r = realOrNull(d);
          return r === null || (!!realArtifact && (r === realArtifact || r.startsWith(realArtifact + path.sep)));
        };

        const removedDirs: string[] = []; // nested dirs of deleted targets
        for (const { id, file } of targets) {
          try {
            if (removedDirs.some(d => file.startsWith(d + path.sep))) { deleted.push(id); continue; } // covered by a deleted ancestor
            const dir = path.dirname(file);
            const realDir = realOrNull(dir);
            if (!contained(dir)) { skip(id, "outside session"); continue; }
            const nested = path.join(dir, id);
            if (path.dirname(nested) !== dir || nested === dir) { skip(id, "invalid target"); continue; } // strict child of `dir`, whatever the id
            const refs = registry.list()
              .filter((r: any) => {
                if (r.kind !== "sub" || !r.sessionFile) return false;
                const f = path.resolve(r.sessionFile);
                if (f !== file && !f.startsWith(nested + path.sep)) return false;
                try { return !!sessionFileBelongsToRoot(f, root); } catch { return false; }
              })
              .sort((a: any, b: any) => depth(path.resolve(b.sessionFile)) - depth(path.resolve(a.sessionFile))); // deepest first
            if (!lstatOrNull(file) && !refs.length) { skip(id, "not found"); continue; }
            if (keepRunning && refs.some((r: any) => r.status === "running")) { skip(id, "running"); continue; }
            let blocked = false;
            for (const r of refs) {
              if (keepRunning && r.status === "running") { blocked = true; break; } // started running since the check above
              if (!keepRunning && r.status === "running" && r.session) await r.session.abort({ reason: "OmpDeck delete" });
              await lifecycle.release(r.id, r); // no tombstone: unregistered
            }
            if (blocked) { skip(id, "running"); continue; }
            // Teardown awaited: the filesystem may have changed under us. Nothing is removed unless `dir` is still the same place inside the artifact dir.
            if (realOrNull(dir) !== realDir || !contained(dir) || realOrNull(artifactDir) !== realArtifact) { skip(id, "outside session"); continue; }
            const sidecars = [file, file + ".tombstone", ...["md", "json", "patch"].map(ext => path.join(dir, `${id}.${ext}`))];
            try {
              for (const e of fs.readdirSync(dir)) if (e.startsWith(id + ".nested-") && e.endsWith(".patch")) sidecars.push(path.join(dir, e));
            } catch {}
            for (const f of sidecars) fs.rmSync(f, { force: true });
            const n = lstatOrNull(nested);
            if (n?.isSymbolicLink()) fs.unlinkSync(nested); // never follow a link out of the artifact dir
            else if (n) fs.rmSync(nested, { recursive: true, force: true });
            removedDirs.push(nested);
            deleted.push(id);
          } catch (e: any) { log(`delete_agents ${id} failed: ${e}`); skip(id, String(e?.message ?? e)); }
        }
        const sweep = () => {
          try {
            let any = false;
            for (const r of registry.list()) {
              if (r.kind !== "sub" || !deleted.includes(r.id) || r.session || (r.status !== "parked" && r.status !== "aborted")) continue;
              if (!r.sessionFile || fs.existsSync(r.sessionFile) || !sessionFileBelongsToRoot(r.sessionFile, root)) continue;
              registry.unregister(r.id, r); any = true;
            }
            if (any) schedule();
          } catch (e) { log("delete_agents sweep failed: " + e); }
        };
        if (deleted.length) {
          sweep();
          for (const ms of [2000, 10000]) { const t: any = setTimeout(sweep, ms); t?.unref?.(); }
        }
        schedule();
        return { ok: true, value: { deleted, skipped } };
      }

      // prompt() may resolve only when the whole turn ends: reply once it has been accepted (it did not reject within the
      // grace window) and only log a later failure.
      async function accepted(prompt: unknown, what: string): Promise<{ ok: boolean; error?: string }> {
        const turn = Promise.resolve(prompt);
        const early = await Promise.race([
          turn.then(() => undefined, (e: any) => ({ error: String(e?.message ?? e) })),
          Bun.sleep(300).then(() => undefined),
        ]);
        turn.catch((e: any) => log(what + " turn failed: " + e));
        return early ? { ok: false, error: early.error } : { ok: true };
      }

      // omp checks text pasted into its composer for secrets and keeps a found one out of the conversation. Text sent here
      // skips that paste, so it gets the same check: `prompt()` replaces every value registered with the session. The
      // error of a question nobody answered: nothing may be sent then.
      async function protectSecrets(sess: any, text: string): Promise<string | undefined> {
        if (typeof sess.registerNamedSecret !== "function") return; // an omp without named secrets has no such check either
        const [{ detectPastedSecrets }, { cfgSecretsEnabled, isSecretsPasteEnabled }, { generateEphemeralSecretId }] = await Promise.all([
          import("@oh-my-pi/pi-coding-agent/secrets/detect"),
          import("@oh-my-pi/pi-coding-agent/secrets/settings"),
          import("@oh-my-pi/pi-coding-agent/secrets/id"),
        ]);
        if (!isSecretsPasteEnabled(cfgSecretsEnabled.get(sess.settings))) return;
        const found = new Map<string, string>(detectPastedSecrets(text).map(s => [s.value, s.label]));
        if (!found.size) return;
        const store = await sess.userSecretStore.catch(() => undefined);
        for (const value of [...found.keys()]) {
          const known = sess.obfuscator?.findNamedSecretIdByValue(value);
          const saved = known ? undefined : store?.findIdByValue(value);
          if (saved) await sess.registerNamedSecret(saved, value);
          if (known || saved) found.delete(value);
        }
        if (!found.size) return;
        const protect = "Protect", plain = "Not a secret";
        const answer = await mainCtx.ui.select(
          `Secret detected: ${[...new Set(found.values())].join(", ")}`,
          [
            { label: protect, description: "The model sees a placeholder; tools get the value, in this session only" },
            { label: plain, description: "Send it to the model as written" },
          ],
          // Not `timeout`: when that runs out, omp picks the highlighted option.
          { signal: AbortSignal.timeout(120_000), [USER_ONLY]: true },
        );
        if (answer === plain) return;
        if (answer !== protect) return "it may contain a secret, and the question about that was not answered";
        const ids = new Set<string>(sess.obfuscator?.getNamedSecrets().map((s: { id: string }) => s.id));
        for (const value of found.keys()) {
          const id = generateEphemeralSecretId(ids);
          ids.add(id);
          await sess.registerNamedSecret(id, value, { ephemeral: true });
        }
      }

      // == Enter while omp works under `steeringTarget: steer` (input-controller.ts #promptSteer), whatever the setting says.
      // Attachments load like paths pasted into the composer: images as images, anything else as its path.
      async function steer(cmd: any): Promise<any> {
        if (!sameRoot(cmd)) return { ok: false, error: "session changed" };
        const sess = mainSession();
        if (typeof sess?.prompt !== "function") return { ok: false, error: "steering unavailable" };
        const images: unknown[] = [], paths: string[] = [];
        for (const file of Array.isArray(cmd.attachments) ? cmd.attachments : []) {
          if (typeof file !== "string") continue;
          const { loadImageInput } = await import("@oh-my-pi/pi-coding-agent/utils/image-loading");
          const image = await loadImageInput({ path: file, cwd: mainCtx.sessionManager.getCwd(), autoResize: false });
          if (image) images.push({ type: "image", data: image.data, mimeType: image.mimeType });
          else paths.push(/\s/.test(file) ? JSON.stringify(file) : file);
        }
        const text = [...paths, String(cmd.text ?? "")].join(paths.length ? " " : "");
        if (!text.trim() && !images.length) return { ok: false, error: "nothing to send" };
        const refused = await protectSecrets(sess, text);
        if (refused) return { ok: false, error: refused };
        // An image to load or a question to answer takes time: by now this could reach another session or start a new turn.
        if (!sameRoot(cmd)) return { ok: false, error: "session changed" };
        if (sess.isStreaming !== true) return { ok: false, error: "omp is idle: nothing to steer" };
        return accepted(sess.prompt(text, { streamingBehavior: "steer", ...(images.length ? { images } : {}) }), "steer");
      }

      async function handle(cmd: any): Promise<any> {
        if (cmd.t === "list") return { ok: true, snapshot: snapshot() };
        if (cmd.t === "steer") return steer(cmd);
        if (browser && String(cmd.t).startsWith("browser_")) {
          return browser.browserCommand(cmd, () => {
            const sess = mainSession();
            return sess?.settings && { cwd: sess.sessionManager.getCwd(), settings: sess.settings };
          });
        }
        // Before text that reaches omp as one `send` event: only omp's paste handler looks for secrets.
        if (cmd.t === "check_secrets") {
          const sess = mainSession();
          if (!sess) return { ok: false, error: "no main session" };
          const root = rootFile();
          const refused = await protectSecrets(sess, String(cmd.text ?? ""));
          if (refused) return { ok: false, error: refused };
          return mainSession() === sess && rootFile() === root ? { ok: true } : { ok: false, error: "session changed" };
        }
        if (cmd.t === "editor_draft") {
          if (cmd.root !== rootFile()) return { ok: false, code: "root_mismatch" };
          if (mainIdle() !== true || navigationInFlight || pendingUi.size) return { ok: false, code: "busy" };
          const session = mainSession();
          const composer: DraftComposer | undefined = G.__ompdeckComposers?.get(session);
          if (!composer || typeof composer.richText !== "function" || !Array.isArray(composer.pendingImages)) {
            return { ok: false, error: "editor unavailable" };
          }
          const plain = draftText(composer.richText());
          const mask = session.obfuscator;
          const text = mask?.obfuscates() ? mask.obfuscate(plain) : plain;
          if (Buffer.byteLength(text) > MAX_MOVED_TEXT) return { ok: false, code: "too_large" };
          return { ok: true, value: { text, images: composer.pendingImages.length } };
        }
        // The grid cannot tell a ghost prediction over an empty buffer from a draft with the cursor at its start.
        if (cmd.t === "editor_state") {
          if (typeof mainCtx.ui?.getEditorText !== "function") return { ok: false, error: "editor unavailable" };
          return { ok: true, value: { empty: mainCtx.ui.getEditorText() === "" } };
        }
        if (cmd.t === "refresh_provider") {
          if (typeof cmd.provider !== "string" || !cmd.provider) return { ok: false, error: "provider is required" };
          if (typeof mainCtx.modelRegistry?.refreshProvider !== "function") return { ok: false, error: "provider refresh unavailable" };
          try {
            // Match omp's /login and /logout: refresh the provider's online catalog, then the
            // session's scoped models via ctx or the established mainSession helper, when available.
            await mainCtx.modelRegistry.refreshProvider(cmd.provider, "online");
            // 18.18.9 exposes the registry on ctx, but scoped refresh belongs to AgentSession.
            if (typeof mainCtx.refreshScopedModels === "function") await mainCtx.refreshScopedModels();
            else {
              const session = mainSession();
              if (typeof session?.refreshScopedModels === "function") await session.refreshScopedModels();
            }
            refreshNow();
            return { ok: true };
          } catch (error) { return { ok: false, error: error instanceof Error ? error.message : String(error) }; }
        }
        if (cmd.t === "refresh_limits") {
          const models = mainCtx.modelRegistry;
          const session = mainSession();
          if (typeof models?.refresh !== "function" || typeof session?.settings?.reloadFromDisk !== "function") return { ok: false, error: "refresh unavailable" };
          try {
            // Compaction points. omp's own watcher reads them seconds later and tells nobody.
            await session.settings.reloadFromDisk();
            // models.yml. The session keeps the window of the row it was bound to.
            await models.refresh("offline");
            const now = session.model;
            const found = now && models.find(now.provider, now.id);
            const next = found && (models.fitContextWindow?.(found, session.settings) ?? found);
            // As omp does for its own window policies: only the window moves, nothing is written and no
            // provider session is reset. Safe during a turn.
            if (next && next.contextWindow !== now.contextWindow) session.agent.setModel({ ...now, contextWindow: next.contextWindow });
            refreshNow();
            return { ok: true };
          } catch (error) { return { ok: false, error: error instanceof Error ? error.message : String(error) }; }
        }
        if (cmd.t === "delete_agents") return deleteAgents(cmd);
        if (cmd.t === "fork_at" || cmd.t === "navigate") {
          const want = rootFile();
          if (typeof cmd.root !== "string" || !want || cmd.root !== want) return { ok: false, error: "session changed" };
          const sm = mainCtx.sessionManager;
          const id = String(cmd.entryId ?? "");
          const entry = sm.getEntry?.(id);
          if (!entry) return { ok: false, error: "no such entry" };
          if (cmd.t === "navigate") {
            // navigateTree has no streaming guard of its own: idle only.
            if (mainIdle() !== true) return { ok: false, error: "busy" };
            if (navigationInFlight) return { ok: false, error: "busy" };
            navigationInFlight = true;
            try {
              const cc = commandContext();
              if (typeof cc?.navigateTree !== "function") return { ok: false, error: "navigation unavailable" };
              const oldLeaf = mainLeaf();
              let value: MovedDraft | undefined;
              let beforePrompt: boolean | undefined;
              if (cmd.summarize === true) {
                // The command context's navigateTree cannot carry custom instructions: run the session's own (what /tree does), then redraw.
                const sess = mainSession();
                if (typeof sess?.navigateTree !== "function") return { ok: false, error: "navigation unavailable" };
                const instructions = typeof cmd.customInstructions === "string" && cmd.customInstructions.trim() ? cmd.customInstructions : undefined;
                const r = await sess.navigateTree(id, { summarize: true, customInstructions: instructions, requireIdle: true });
                if (r?.aborted) return { ok: false, error: "summarization cancelled" };
                if (r?.cancelled) return { ok: false, error: "navigation cancelled" };
                await redraw(oldLeaf, id, r);
                beforePrompt = r.editorText !== undefined || r.editorRichText !== undefined || (r.editorImages?.length ?? 0) > 0;
                if (cmd.takeEditor === true && sameRoot(cmd) && beforePrompt) {
                  let text = r.editorText ?? "";
                  if (r.editorRichText) {
                    try { text = draftText(r.editorRichText); } catch { /* old plain text remains available */ }
                  }
                  value = movedDraft(text, r.editorImages ?? []);
                }
              } else {
                const ui = mainCtx.ui;
                let before: string | undefined;
                let composer: DraftComposer | undefined;
                let savedImages: unknown[] | undefined;
                let setDraft: DraftComposer["setDraft"] | undefined;
                let hadOwnSetDraft = false;
                let restored: { text: string; shown: string; images?: unknown[] } | undefined;
                let editorText = "";
                let images: unknown[] = [];
                let editorImages = 0;
                if (cmd.takeEditor === true) {
                  try {
                    composer = G.__ompdeckComposers?.get(mainSession());
                    const content = entry.type === "message" ? entry.message?.content : entry.content;
                    if (typeof ui?.getEditorText === "function" && (Array.isArray(content) || typeof content === "string")) {
                      const draft = ui.getEditorText();
                      if (typeof draft === "string" && (entry.type !== "message" || entry.message?.role === "user")) {
                        if (typeof content === "string") editorText = content;
                        else for (const part of content) {
                          if (part.type === "text") editorText += part.text ?? "";
                          else if (part.type === "image") images.push(part);
                        }
                        // omp restores into trim-empty drafts, even if one already has images.
                        if (!draft.trim() && Array.isArray(composer?.pendingImages) && (draft || composer.pendingImages.length)) {
                          savedImages = [...composer.pendingImages];
                        }
                        editorImages = images.length;
                        before = draft;
                      }
                    }
                  } catch (e) { log("cannot read editor before navigation: " + e); }
                }
                if (before !== undefined && composer && typeof composer.setDraft === "function") {
                  try {
                    const original = composer.setDraft;
                    hadOwnSetDraft = Object.hasOwn(composer, "setDraft");
                    composer.setDraft = function (text, images) {
                      original.call(this, text, images);
                      try {
                        const shown = ui.getEditorText();
                        if (typeof shown === "string") restored = { text, shown, images };
                      } catch (e) { log("cannot read restored editor draft: " + e); }
                    };
                    setDraft = original;
                  } catch (e) { log("cannot observe navigated editor draft: " + e); }
                }
                let r;
                try {
                  r = await cc.navigateTree(id, { summarize: false });
                } finally {
                  if (setDraft && composer) {
                    if (hadOwnSetDraft) composer.setDraft = setDraft;
                    else delete (composer as Partial<DraftComposer>).setDraft;
                  }
                }
                if (r?.cancelled) return { ok: false, error: "navigation cancelled" };
                if (before !== undefined && mainLeaf() !== id && sameRoot(cmd) && mainCtx.ui === ui) {
                  try {
                    if (setDraft && composer && restored && ui.getEditorText() === restored.shown) {
                      // omp may collapse image markers into chips while setting the draft.
                      // Check ownership against what it showed, but do not send those markers.
                      editorImages = restored.images?.length ?? 0;
                      editorText = withoutAttachmentMarkers(restored.text, editorImages);
                      if (Buffer.byteLength(editorText) <= MAX_MOVED_TEXT
                        && (savedImages || typeof composer.clearDraft === "function")) {
                        if (savedImages) setDraft.call(composer, before, savedImages);
                        else composer.clearDraft({ recall: false });
                        value = movedDraft(restored.text, restored.images ?? []);
                      }
                    } else {
                      editorText = withoutAttachmentMarkers(editorText, editorImages);
                      if (Buffer.byteLength(editorText) <= MAX_MOVED_TEXT) {
                        if (editorImages > 0) {
                          if (!restored && !before.trim() && !composer?.pendingImages.length) restoreMovedDraft({ editorText, editorImages: images });
                          value = movedDraft(editorText, images);
                        } else if (setDraft || before.trim()) {
                          value = { editorText, editorImages };
                        } else if (!composer && before === "" && editorImages === 0 && typeof ui.setEditorText === "function") {
                          // Older UI hooks can take text-only prompts. Leave image prompts in omp:
                          // clearing just the text would leave hidden attachments in its editor.
                          if (ui.getEditorText() === editorText) ui.setEditorText("");
                          value = { editorText, editorImages: 0 };
                        }
                      }
                    }
                  } catch (e) { log("cannot take navigated editor draft: " + e); }
                }
              }
              schedule();
              const leaf = mainLeaf(), tail = mainTail();
              if (leaf === oldLeaf && id === oldLeaf) return { ok: true, leaf, tail, message: "Already at this point" };
              return value || beforePrompt !== undefined
                ? { ok: true, leaf, tail, value: { ...value, beforePrompt } }
                : { ok: true, leaf, tail };
            } finally {
              navigationInFlight = false;
            }
          }
          if (entry.type !== "message") return { ok: false, error: "only message entries can be forked" };
          if (!SessionManager) return { ok: false, error: "fork unavailable" };
          // Second manager on the same file: the live tab keeps its session, leaf and screen.
          await sm.flush?.();
          const file = sm.getSessionFile?.();
          if (!file) return { ok: false, error: "session has no file" };
          const m2 = await SessionManager.open(file, undefined, undefined, { suppressBreadcrumb: true });
          try {
            const newFile = m2.createBranchedSession(forkCut(m2, id), { copyArtifacts: true });
            await m2.flush?.();
            if (!newFile) return { ok: false, error: "fork produced no file" };
            return { ok: true, newFile };
          } finally { try { await m2.close?.(); } catch {} }
        }
        if (cmd.t === "abort_branch_summary") {
          // == Esc in the /tree selector while it summarises: aborts the in-flight navigate's
          // summary; that navigate then answers "summarization cancelled". Commands run
          // concurrently per connection, so this reaches omp while navigate awaits.
          if (typeof cmd.root !== "string" || cmd.root !== rootFile()) return { ok: false, error: "session changed" };
          const sess = mainSession();
          if (typeof sess?.abortBranchSummary !== "function") return { ok: false, error: "cancelling unavailable" };
          sess.abortBranchSummary();
          return { ok: true };
        }
        if (cmd.t === "answer_ui") {
          const want = rootFile();
          if (typeof cmd.root !== "string" || !want || cmd.root !== want) return { ok: false, error: "session changed" };
          if (typeof cmd.pid === "number" && cmd.pid !== process.pid) return { ok: false, error: "no such request" };
          const p = pendingUi.get(Number(cmd.id));
          if (!p) return { ok: false, error: "no such request" };
          if (p.plan) return await p.plan(cmd.value) ? { ok: true } : { ok: false, error: "The plan review changed or that choice is unavailable." };
          if (p.search && cmd.value !== null && cmd.value !== undefined) {
            const { query, more, revision, index } = cmd.value;
            if (typeof query === "string" && Buffer.byteLength(query) <= 1024 && typeof more === "boolean") {
              p.search.run(query, more);
              return { ok: true };
            }
            const item = Number.isInteger(index) && p.search.items[index];
            if (!item || revision !== p.summary.extension.revision) return { ok: false, error: "Search results changed." };
            p.resolve(item.value);
            return { ok: true };
          }
          if (p.summary.declinable && (cmd.value === null || cmd.value === undefined || cmd.value === "decline")) {
            p.resolve(cmd.value === "decline" ? "decline" : "cancel"); // omp's ExtensionFormDismissal
            return { ok: true };
          }
          if (cmd.value === "decline") return { ok: false, error: "this form cannot be declined" };
          if (p.form && cmd.value !== null && cmd.value !== undefined) {
            const r = formAnswer(p.form, p.summary.form.fields.length, p.summary.form.cards.length, cmd.value);
            if (!r.ok) return { ok: false, error: r.error }; // stays pending: the phone corrects and resubmits
            p.resolve(r.value);
            return { ok: true };
          }
          p.resolve(cmd.value ?? undefined); // null = cancel, as a local Esc
          return { ok: true };
        }
        if (cmd.t === "pin_account") {
          // == `/session pin` (AgentSession.pinCurrentProviderOAuthAccount); null credentialId clears the session's sticky
          // account (authStorage.sessions.clear), so omp ranks the accounts again on the next request.
          const want = rootFile();
          if (typeof cmd.root === "string" && want && cmd.root !== want) return { ok: false, error: "session changed" };
          const sess = mainSession();
          const provider = sess?.model?.provider;
          if (!sess || typeof provider !== "string" || provider !== cmd.provider) return { ok: false, error: "the session's model changed provider" };
          if (sess.isStreaming) return { ok: false, error: "busy: wait for the reply to finish" };
          if (cmd.credentialId === null || cmd.credentialId === undefined) {
            const sessions = sess.modelRegistry?.authStorage?.sessions;
            if (typeof sessions?.clear !== "function") return { ok: false, error: "unpinning unavailable" };
            sessions.clear(provider, sess.sessionId);
          } else {
            if (typeof sess.pinCurrentProviderOAuthAccount !== "function") return { ok: false, error: "pinning unavailable" };
            const target = providerAccounts(sess.modelRegistry?.authStorage, provider, sess.sessionId).find(a => String(a.credentialId) === String(cmd.credentialId));
            if (!target || !sess.pinCurrentProviderOAuthAccount(target.credentialId)) return { ok: false, error: "that account is no longer available" };
          }
          schedule();
          return { ok: true };
        }
        if (cmd.t === "set_label") {
          // == the /tree selector's label edit: a `label` entry appended to the live session (any state; it is only an append).
          if (!sameRoot(cmd)) return { ok: false, error: "session changed" };
          const sm = mainCtx.sessionManager;
          const id = String(cmd.entryId ?? "");
          if (!sm.getEntry?.(id)) return { ok: false, error: "no such entry" };
          if (typeof sm.appendLabelChange !== "function") return { ok: false, error: "labels unavailable" };
          const label = typeof cmd.label === "string" && cmd.label.trim() ? cmd.label.trim() : undefined;
          sm.appendLabelChange(id, label);
          schedule();
          return { ok: true };
        }
        if (cmd.t === "reanswer_ask") return reanswerAsk(cmd);
        if (cmd.t === "advisor_config") return advisorConfig(cmd);
        if (cmd.t === "task_model_override") return taskModelOverride(cmd);
        if (cmd.t === "picker_info") return pickerInfo();
        if (cmd.t === "switch_model") return switchModel(cmd);
        if (cmd.t === "set_effort") return setEffort(cmd);
        if (cmd.t !== "kill" && cmd.t !== "revive" && cmd.t !== "chat") return { ok: false, error: "unknown cmd" };
        // The tab may have moved to another root session (/new, /resume) since the command was composed.
        const want = rootFile();
        if (typeof cmd.root !== "string" || !want || cmd.root !== want) return { ok: false, error: "session changed" };
        const lifecycle = AgentLifecycleManager.global();
        const ref = registry.get(String(cmd.id));
        if (!ref || ref.kind !== "sub") return { ok: false, error: "no such subagent" };
        // The registry keeps agents of earlier sessions (/new, /fork, /resume): only the current root's agents are controllable.
        const root = rootFile();
        let owned = false;
        try { owned = !!(root && ref.sessionFile && sessionFileBelongsToRoot(ref.sessionFile, root)); } catch {}
        if (!owned) return { ok: false, error: "no such subagent" };
        switch (cmd.t) {
          case "kill": // == Hub `x`
            if (ref.status === "running" && ref.session) await ref.session.abort({ reason: "OmpDeck kill" });
            return { ok: true, released: await lifecycle.release(ref.id, ref, { tombstone: true }) };
          case "revive": // == Hub `r`
            await lifecycle.ensureLive(ref.id); return { ok: true, status: registry.get(ref.id)?.status };
          default: { // chat == transcript-viewer input: revives parked, steers running, prompts idle
            const s = await lifecycle.ensureLive(ref.id);
            const text = String(cmd.text ?? "");
            const refused = await protectSecrets(s, text);
            if (refused) return { ok: false, error: refused };
            if (cmd.root !== rootFile()) return { ok: false, error: "session changed" };
            return accepted(s.prompt(text, { streamingBehavior: "steer" }), "chat");
          }
        }
      }
      async function deliver(command: Record<string, unknown>): Promise<{ ok: boolean; error?: string; code?: string }> {
        const title = command.title, text = command.text, details = command.details;
        if (typeof title !== "string") return { ok: false, error: "title must be a string of at most 200 characters" };
        let titleChars = 0;
        for (const _char of title) if (++titleChars > 200) return { ok: false, error: "title must be at most 200 characters" };
        if (typeof text !== "string" || Buffer.byteLength(text) > 40 * 1024) return { ok: false, error: "text must be a string of at most 40960 bytes" };
        if (details !== undefined && !object(details)) return { ok: false, error: "details must be an object" };
        if (command.triggerTurn !== undefined && typeof command.triggerTurn !== "boolean") return { ok: false, error: "triggerTurn must be a boolean" };
        const customType = command.customType === undefined ? "ompdeck-wait" : command.customType;
        if (customType !== "ompdeck-wait" && customType !== "ompdeck-watch" && customType !== "ompdeck-message") return { ok: false, error: "customType must be ompdeck-wait, ompdeck-watch or ompdeck-message" };
        try {
          if (!sameRoot(command)) return { ok: false, error: "session changed", code: "root_mismatch" };
          // omp's aside mode starts an idle turn even when triggerTurn is false. nextTurn
          // retains passive messages without starting/draining a turn, including while busy.
          await api.sendMessage(
            { customType, content: `${title}\n\n${text}`, display: true, details: { title, ...details } },
            { deliverAs: command.triggerTurn === false ? "nextTurn" : "aside", triggerTurn: command.triggerTurn !== false },
          );
          return { ok: true };
        } catch (error) {
          return { ok: false, error: error instanceof Error ? error.message : String(error) };
        }
      }
      const reply = (s: any, rid: any, r: any) => { let l: string; try { l = JSON.stringify({ t: "reply", rid, ...r }) + "\n"; } catch { l = JSON.stringify({ t: "reply", rid, ok: false, error: "unserializable reply" }) + "\n"; } write(s, l); };

      type ParkCommand = { rid: number; root: string; expiresAt: number };
      const parkTimeValid = (cmd: ParkCommand) => Date.now() < cmd.expiresAt;
      let parkInFlight = false;
      let activeCommands = 0, commandGeneration = 0;

      function parkReadiness(ctx: ExtensionContext, session: AgentSession, root: string): string | undefined {
        if (mainCtx !== ctx || rootFile() !== root || mainSession() !== session || session.sessionManager !== ctx.sessionManager) {
          return "session changed";
        }
        if (typeof worktreeOnExit?.get !== "function" || ctx.mode !== "tui" || ctx.hasUI !== true
          || typeof ctx.shutdown !== "function" || typeof session.waitForIdle !== "function"
          || typeof session.getGoalModeState !== "function" || !uiState.parkHooks.has(ctx.ui)) {
          return "parking safety APIs unavailable";
        }
        // Normal TUI shutdown can prompt about, or remove, owned worktrees. Never request that on a background park.
        if (worktreeOnExit.get(session.settings) !== "keep") return "worktree exit policy is not keep";
        if (ctx.isIdle?.() !== true || ctx.hasPendingMessages?.() !== false || session.queuedMessageCount !== 0
          || session.isStreaming !== false || session.hasAdmittedSubmission !== false || session.isDisposed !== false
          || session.isAborting !== false || session.isRetrying !== false || session.isCompacting !== false
          || session.hasPostPromptWork !== false || session.isBashRunning !== false || session.hasPendingBashMessages !== false
          || session.isEvalRunning !== false || session.hasPendingPythonMessages !== false
          || session.agent?.peekSteeringQueue?.()?.length !== 0 || session.agent?.peekFollowUpQueue?.()?.length !== 0
          || session.agent?.peekUndeliveredQueuedMessages?.()?.length !== 0 || session.yieldQueue?.has?.() !== false) {
          return "session has active or queued work";
        }
        if (ctx.ui.getEditorText?.() !== "") return "session editor has a draft or is unavailable";
        if (typeof ctx.getPendingPlanReview !== "function" || ctx.getPendingPlanReview() !== undefined
          || uiState.dialogs !== 0 || pendingUi.size !== 0 || pendingTools.size !== 0) {
          return "session has a pending dialog, review, or tool call";
        }
        const goal = session.getGoalModeState();
        if (goal !== undefined && (goal?.mode !== "active" || !["complete", "dropped"].includes(goal?.goal?.status))) {
          return "session has an ongoing goal";
        }
        // Inspect the job manager directly: the wake predicate can miss suppressed deliveries.
        if (!("asyncJobManager" in session)) return "async job safety API unavailable";
        const jobs = session.asyncJobManager;
        if (jobs !== undefined) {
          const all = jobs?.getAllJobs?.(), delivery = jobs?.getDeliveryState?.();
          if (!Array.isArray(all) || delivery?.queued !== 0 || delivery.delivering !== false
            || all.some(job => !["completed", "failed", "cancelled"].includes(job?.status) || !Number.isFinite(job.endTime))) {
            return "session has running async jobs or pending results";
          }
        }
        if ((registry.list() as AgentRef[]).some(ref =>
          ref.kind !== "main" && (ref.session !== null || !["parked", "aborted"].includes(ref.status)))) {
          return "process has a live child agent";
        }
      }

      async function parkIdle(s: ToolClient, raw: unknown): Promise<void> {
        const deny = (reason: string) => reply(s, object(raw) ? raw.rid : undefined, { ok: false, code: "park_refused", error: reason });
        if (!object(raw) || typeof raw.rid !== "number" || !Number.isSafeInteger(raw.rid)
          || typeof raw.expiresAt !== "number" || !Number.isSafeInteger(raw.expiresAt)
          || typeof raw.root !== "string") return deny("invalid parking request");
        const cmd: ParkCommand = { rid: raw.rid, root: raw.root, expiresAt: raw.expiresAt };
        if (!parkTimeValid(cmd)) return deny("parking request expired");
        if (parkInFlight || activeCommands !== 0) return deny("another control command is in progress");
        if (!sameRoot(cmd) || !cmd.root.endsWith(".jsonl")) return deny("session changed or has no saved journal");
        parkInFlight = true;
        let accepted = false;
        try {
          const ctx: ExtensionContext = mainCtx;
          const session: AgentSession | undefined = mainSession();
          const readHeader = readParkHeader, root = cmd.root;
          if (!session || !readHeader) return deny("parking safety APIs unavailable");
          const sm = session.sessionManager;
          const generation = commandGeneration;
          const unavailable = () => !parkTimeValid(cmd) ? "parking request expired"
            : G.__ompdeckCtl?.close !== close || s.data.writer.closed || activeCommands !== 0 || commandGeneration !== generation
              ? "control request superseded"
            : parkReadiness(ctx, session, root);
          let error = unavailable();
          if (error) return deny(error);
          if (typeof sm.flush !== "function" || typeof sm.getEntry !== "function") return deny("journal safety APIs unavailable");
          await session.waitForIdle();
          error = unavailable();
          if (error) return deny(error);
          await sm.flush();
          error = unavailable();
          if (error) return deny(error);
          const leaf = sm.getLeafId?.(), id = sm.getSessionId?.();
          if (typeof id !== "string" || !id || typeof leaf !== "string" || !leaf
            || sm.getLeafEntry?.()?.id !== leaf || sm.isSessionOnDisk?.() !== true) {
            return deny("session has no durable journal leaf");
          }
          const before = fs.lstatSync(root, { bigint: true });
          const size = Number(before.size);
          if (!before.isFile() || size === 0 || !Number.isSafeInteger(size)) return deny("session journal is not a regular file");
          if (await readHeader(root) !== id) return deny("session journal has no matching header");
          error = unavailable();
          if (error) return deny(error);

          // flush() drains pending writes, but a bare branch move changes only the in-memory
          // leaf. Verify the on-disk replay leaf using just the last record, not a full reload.
          const tail = Buffer.allocUnsafe(Math.min(size, 1024 * 1024));
          const file = await fs.promises.open(root, "r");
          try {
            const { bytesRead } = await file.read(tail, 0, tail.length, size - tail.length);
            if (bytesRead !== tail.length) return deny("session journal changed while reading");
          } finally { await file.close(); }
          let end = tail.length;
          while (end > 0) {
            const byte = tail[end - 1];
            if (byte !== 0x0a && byte !== 0x0d && byte !== 0x09 && byte !== 0x20) break;
            end--;
          }
          const separator = end > 0 ? tail.lastIndexOf(0x0a, end - 1) : -1;
          if (separator < 0) return deny("session journal has no verifiable final record");
          const last: unknown = JSON.parse(tail.toString("utf8", separator + 1, end));
          if (!object(last) || typeof last.id !== "string") return deny("session journal has no valid final entry");
          const recorded = sm.getEntry(last.id);
          if (!recorded || recorded.type !== last.type || recorded.parentId !== last.parentId
            || (last.activeLeafId === undefined ? last.id : last.activeLeafId) !== leaf) {
            return deny("session journal does not restore the current leaf");
          }
          await session.waitForIdle();
          const jobs = session.asyncJobManager;
          if (jobs) {
            // Public job listings intentionally hide foreground-backed jobs, even if an
            // aborted bash tool released its foreground wait before the process exited.
            if (typeof jobs.waitForAll !== "function") return deny("async job settlement API unavailable");
            const { promise, resolve } = Promise.withResolvers<boolean>();
            const deadline = setImmediate(() => resolve(false));
            try {
              if (!await Promise.race([jobs.waitForAll().then(() => true), promise])) return deny("async jobs are still settling");
            } finally { clearImmediate(deadline); }
          }
          const after = fs.lstatSync(root, { bigint: true });
          if (!after.isFile() || after.dev !== before.dev || after.ino !== before.ino || after.size !== before.size
            || after.mtimeMs !== before.mtimeMs || after.ctimeMs !== before.ctimeMs
            || after.mtimeNs !== before.mtimeNs || after.ctimeNs !== before.ctimeNs
            || sm.getLeafId() !== leaf || sm.getSessionId() !== id) return deny("session journal changed during parking");
          error = unavailable();
          if (error) return deny(error);
          if (!parkTimeValid(cmd)) return deny("parking request expired");

          // No await between the final fence, queuing the reply, and requesting normal shutdown.
          // A reply accepts the request, not process exit or successful teardown. The TUI
          // request itself also checks its private pending-submission slot at the settled boundary.
          if (s.data.writer.queue.length !== 0 || s.writableLength) return deny("control socket is backpressured");
          reply(s, cmd.rid, { ok: true });
          if (s.data.writer.closed) return;
          accepted = true;
          ctx.shutdown();
        } catch (e) {
          log("parking failed: " + e);
          if (!accepted) deny("could not verify safe session shutdown");
        } finally { parkInFlight = false; }
      }

      // ---- endpoint ----
      const onOpen = (s: any) => {
        s.data = { buf: "", snapshots: true, tools: false, writer: { queue: [], bytes: 0, closed: false } }; clients.add(s);
        const tools = toolProcess.__ompdeckTools ?? [];
        write(s, JSON.stringify({
          t: "hello", v: 1, pid: process.pid,
          ui_hook: uiState.hook,
          extension_revision: EXTENSION_REVISION,
          omp: String(VERSION),
          features: [...(tools.length ? ["tools", "deliver", "deliver_no_wake"] : []), "park_idle", ...(browser ? ["browser"] : [])],
          ...(tools.length ? { tools } : {}),
        }) + "\n");
        write(s, JSON.stringify(snapshot()) + "\n", true);
      };
      const onData = (s: any, chunk: any) => {
        const st = s.data; if (!st) return;
        st.buf += chunk.toString();
        if (st.buf.length > 8 * 1024 * 1024) { st.buf = ""; return; } // runaway client without newlines
        for (let i; (i = st.buf.indexOf("\n")) >= 0;) {
          const line = st.buf.slice(0, i); st.buf = st.buf.slice(i + 1);
          let cmd: any; try { cmd = JSON.parse(line); } catch { continue; }
          if (!cmd || typeof cmd !== "object") continue;
          if (cmd.t === "subscribe") {
            if (typeof cmd.snapshots !== "boolean" || typeof cmd.tools !== "boolean") { reply(s, cmd.rid, { ok: false, error: "bad subscription" }); continue; }
            st.snapshots = cmd.snapshots; st.tools = cmd.tools;
            if (st.snapshots) write(s, JSON.stringify(snapshot()) + "\n", true);
            reply(s, cmd.rid, { ok: true });
            dispatchTools();
            continue;
          }
          if (cmd.t === "tool_result") {
            const entry = pendingTools.get(cmd.id);
            if (!entry || entry.owner !== s) { reply(s, cmd.rid, { ok: false, error: "no such request" }); continue; }
            if (typeof cmd.ok !== "boolean" || typeof cmd.text !== "string" || (cmd.details !== undefined && !object(cmd.details))) { reply(s, cmd.rid, { ok: false, error: "bad tool result" }); continue; }
            entry.finish(toolResult(cmd.text, !cmd.ok, cmd.details));
            reply(s, cmd.rid, { ok: true });
            continue;
          }
          if (cmd.t === "park_idle") {
            void parkIdle(s, cmd);
            continue;
          }
          commandGeneration++;
          activeCommands++;
          const p = cmd.t === "deliver" ? deliver(cmd) : handle(cmd);
          p.then(r => reply(s, cmd.rid, r), e => reply(s, cmd.rid, { ok: false, error: String(e?.message ?? e) }))
            .finally(() => { activeCommands--; });
        }
      };
      const onClose = (s: ToolClient) => {
        const writer = s.data?.writer;
        if (writer) {
          writer.closed = true;
          writer.queue.length = 0;
          writer.bytes = 0;
          writer.snapshot = undefined;
        }
        clients.delete(s);
        for (const entry of pendingTools.values()) if (entry.owner === s) entry.finish(toolResult("OmpDeck disconnected", true));
      };
      let server: { stop(): void };
      let releaseEndpoint: () => void = () => {}; // Unix: unlink our socket, drop the lock, remove the dir
      let close: () => void = () => {};
      if (PIPE) {
        // Windows: a named pipe has no files to own. A listen error (name held by another omp, or any I/O failure) means
        // "owned elsewhere": tear down quietly. No lock file, no mode check, no unlink.
        const want = Buffer.from(TOKEN!);
        const tokenOk = (line: string): boolean => {
          let m: any; try { m = JSON.parse(line); } catch { return false; }
          if (!m || m.t !== "auth" || typeof m.token !== "string") return false;
          const got = Buffer.from(m.token);
          return got.length === want.length && crypto.timingSafeEqual(got, want);
        };
        const AUTH_MS = 2000, MAX_PENDING = 8;
        let pending = 0; // connections that have not authenticated yet: a flood of them is cut off
        const srv = net.createServer((s: any) => {
          try { s.setEncoding("utf8"); } catch {}
          if (pending >= MAX_PENDING) { s.destroy(); return; }
          pending++;
          let authed = false, counted = true, pre = "";
          const settle = () => { if (counted) { counted = false; pending--; } };
          const timer = setTimeout(() => { if (!authed) { settle(); s.destroy(); } }, AUTH_MS);
          const end = () => { clearTimeout(timer); settle(); if (authed) onClose(s); };
          s.on("data", (chunk: any) => {
            if (authed) return onData(s, chunk);
            pre += chunk;
            const i = pre.indexOf("\n");
            if (i < 0) { if (pre.length > 1024) { clearTimeout(timer); settle(); s.destroy(); } return; }
            clearTimeout(timer); settle();
            if (!tokenOk(pre.slice(0, i))) { s.destroy(); return; }
            authed = true; onOpen(s);
            const rest = pre.slice(i + 1); pre = "";
            if (rest) onData(s, rest);
          });
          s.on("close", end);
          s.on("error", end);
        });
        srv.on("error", (e: any) => {
          log("pipe listen failed: " + e);
          if (G.__ompdeckCtl?.close === close) G.__ompdeckCtl = undefined;
          close();
        });
        try { srv.listen(PIPE); } catch (e) { log("listen failed: " + e); return; }
        server = { stop() { try { srv.close(); } catch {} for (const c of clients) { try { c.destroy?.(); } catch {} } clients.clear(); } };
      } else {
        // The dir must be a private real directory of ours (created 0700 if missing); never chmod/follow anything.
        const me = process.getuid?.();
        const sockPath = path.join(DIR!, "ctl.sock");
        if (Buffer.byteLength(sockPath) >= 108) { log("socket path too long"); return; }
        try { fs.mkdirSync(DIR!, { recursive: true, mode: 0o700 }); } catch (e) { log("mkdir failed: " + e); return; }
        try {
          const st = fs.lstatSync(DIR!);
          if (!st.isDirectory() || (me !== undefined && st.uid !== me) || (st.mode & 0o077) !== 0) { log("ctl dir not private"); return; }
        } catch (e) { log("ctl dir stat failed: " + e); return; }
        // Exclusive ownership via an O_EXCL pid file; a lock whose pid is dead is reclaimed, a live one means another omp serves this dir.
        const lockPath = path.join(DIR!, "ctl.lock");
        // Lock content: "<pid> <starttime>" (/proc/<pid>/stat field 22, parsed after the last ')'). Stale = pid dead or start time differs (pid reuse).
        const startTime = (pid: number): string | null => {
          try { const st = fs.readFileSync(`/proc/${pid}/stat`, "utf8"); return st.slice(st.lastIndexOf(")") + 1).trim().split(/\s+/)[19] ?? null; } catch { return null; }
        };
        const myStart = startTime(process.pid);
        const myLock = `${process.pid} ${myStart ?? ""}`.trim();
        const parseLock = (t: string): { pid: number; start: string | null } => { const [p, s] = t.trim().split(/\s+/); return { pid: parseInt(p, 10), start: s ?? null }; };
        const ownerLive = (t: string): boolean => {
          const { pid, start } = parseLock(t);
          if (!Number.isFinite(pid) || pid <= 0) return false;
          const now = startTime(pid);
          if (now === null) return false;
          return start === null ? true : start === now;
        };
        const tryLock = (): boolean => {
          try { const fd = fs.openSync(lockPath, "wx", 0o600); try { fs.writeSync(fd, myLock); } finally { fs.closeSync(fd); } return true; }
          catch (e: any) { if (e?.code !== "EEXIST") { log("lock failed: " + e); } return false; }
        };
        let locked = tryLock();
        if (!locked) {
          let holder = ""; try { holder = fs.readFileSync(lockPath, "utf8"); } catch {}
          if (holder !== myLock && ownerLive(holder)) { log(`dir owned by live lock ${holder}`); return; }
          // Stale (dead pid, or unreadable/garbage): move it aside atomically, confirm it is the one we judged stale, retry once.
          const aside = `${lockPath}.stale.${process.pid}`;
          try {
            fs.renameSync(lockPath, aside);
            let got = ""; try { got = fs.readFileSync(aside, "utf8"); } catch {}
            if (got === holder) { fs.unlinkSync(aside); locked = tryLock(); }
            else { try { fs.linkSync(aside, lockPath); } catch {} try { fs.unlinkSync(aside); } catch {} log("lost lock reclaim race"); return; }
          } catch (e) { log("stale lock reclaim failed: " + e); return; }
          if (!locked) return;
        }
        const unlock = () => { try { if (fs.readFileSync(lockPath, "utf8") === myLock) fs.unlinkSync(lockPath); } catch {} };
        // We hold the lock, so any socket here is a leftover of a dead process; still only unlink an actual socket of ours.
        try {
          const st = fs.lstatSync(sockPath);
          if (!st.isSocket() || (me !== undefined && st.uid !== me)) { log("refusing to replace non-socket at ctl.sock"); unlock(); return; }
          fs.unlinkSync(sockPath);
        } catch (e: any) { if (e?.code !== "ENOENT") { log("sock stat failed: " + e); unlock(); return; } }
        let bun: any;
        try {
          bun = Bun.listen<object>({
            unix: sockPath,
            socket: { open: onOpen, close: onClose, error: disconnect, data: onData, drain },
          });
        } catch (e) { log("listen failed: " + e); unlock(); return; }
        server = { stop() { try { bun.stop(true); } catch {} } };
        let ino: number | undefined; try { ino = fs.lstatSync(sockPath).ino; } catch {}
        releaseEndpoint = () => {
          // Unlink only an endpoint that is still ours (same inode), then the lock, then the dir if that left it empty.
          try { if (ino !== undefined && fs.lstatSync(sockPath).ino === ino) fs.unlinkSync(sockPath); } catch {}
          unlock();
          try { fs.rmdirSync(DIR!); } catch {}
        };
      }
      let offRegistry: any, tick: any, offProgress: any;
      close = () => {
        try { if (typeof offRegistry === "function") offRegistry(); } catch {}
        try { if (typeof offProgress === "function") offProgress(); } catch {}
        try { clearInterval(tick); clearTimeout(pending); trimClosed = true; clearTimeout(trimTimer); } catch {}
        if (planId !== undefined) pendingUi.delete(planId);
        for (const entry of pendingTools.values()) entry.finish(toolResult("OmpDeck disconnected", true));
        try { server.stop(); } catch {}
        releaseEndpoint();
      };
      try {
        try { wrapUi(ctx.ui); } catch (e) { log("ui hook failed: " + e); uiState.hook = false; }
        offRegistry = registry.onChange(onRegistry); // registered/status_changed/metadata_changed(activity)/removed
        tick = setInterval(() => { if (!clients.size) return; if (modelKey() !== contextKey) recompute(); schedule(); }, 1000); // safety net for isStreaming/mainIdle and progress changes without events
        try { offProgress = api.events.on("task:subagent:progress", schedule); } catch (e) { log("progress listener failed: " + e); }
        G.__ompdeckCtl = {
          setCtx(c: any) {
            mainCtx = c;
            try { wrapUi(c.ui); } catch (e) { log("ui hook failed: " + e); uiState.hook = false; }
            syncPlan(c);
            schedule();
          },
          syncPlan,
          recompute: workEnded,
          schedule,
          close,
        };
      } catch (e) { log("setup failed: " + e); close(); return; }
      log("listening " + (PIPE ?? path.join(DIR!, "ctl.sock")));
      syncPlan(mainCtx);
      recompute();
    }
    function stop() { const c = G.__ompdeckCtl; G.__ompdeckCtl = undefined; c?.close(); }
  } catch (e) { log("factory failed: " + e); }
}
