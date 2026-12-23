// ompdeck-limits.ts — OmpDeck helper: where each model compacts and how large its context window is, read and saved.
// Run headless: env OMPDECK_LIMITS_OUT=<file> [OMPDECK_LIMITS_REQ=<json>] omp --mode rpc --no-session --no-extensions -e <path>
// Inert without OMPDECK_LIMITS_OUT. Works on `session_start` (omp's settings and model registry are ready then) and
// writes one JSON object to OMPDECK_LIMITS_OUT:
//   without a request: {ok, models: {"provider/id": Limits}}
//   {op:"compact", provider, id, input, confirmed}     -> {ok, limits} | {ok, confirm}   input as typed ("f600000", "80%", "" = reset)
//   {op:"window", provider, id, tokens|null, backupDir} -> {ok, limits, backup}           null removes the model's own limit
//   anything else -> {ok:false, error}
// Limits: {tokens?, basis?, source?, own?, window?, ownWindow?, catalogWindow?} — `tokens` is where omp compacts, `own` the
// model's own entry as text, `ownWindow` its own window from models.yml, `catalogWindow` the window without models.yml.
//
// The compaction point goes through omp's own setter. omp has no writer for a model's window, so models.yml is edited here:
// only that one value, as text (comments and layout stay), and the file is replaced only when omp's parser reads the result
// as exactly the old document plus the change and omp's schema accepts it.
import { YAML } from "bun";
import * as fs from "node:fs";
import * as path from "node:path";

const OUT = process.env.OMPDECK_LIMITS_OUT;
const REQ = process.env.OMPDECK_LIMITS_REQ;
const KEEP_BACKUPS = 10;

const isObj = (v: unknown): v is Record<string, any> => !!v && typeof v === "object" && !Array.isArray(v);
const own = (o: unknown, k: string): any => (isObj(o) && Object.hasOwn(o, k) ? o[k] : undefined);
const message = (e: unknown) => (e instanceof Error ? e.message : String(e));
const byHand = (file: string) =>
  new Error(`${path.basename(file)} is written in a way OmpDeck does not edit. Set contextWindow there by hand.`);

// ---------------------------------------------------------------- the text edit

type Line = { indent: number; blank: boolean; key?: string; rest?: string; head?: string };

/** The key of a block-mapping line; `head` is everything up to and including the colon. */
function readLine(raw: string): Line {
  const indent = raw.length - raw.trimStart().length;
  const body = raw.slice(indent);
  if (!body || body.startsWith("#")) return { indent, blank: true };
  const m = /^("(?:[^"\\]|\\.)*"|'(?:[^']|'')*'|[^"'#][^]*?)\s*:(?=\s|$)/.exec(body);
  if (!m) return { indent, blank: false };
  let key = m[1];
  if (key.startsWith('"')) { try { key = JSON.parse(key); } catch { return { indent, blank: false }; } }
  else if (key.startsWith("'")) key = key.slice(1, -1).replaceAll("''", "'");
  return { indent, blank: false, key, head: raw.slice(0, indent + m[0].length), rest: body.slice(m[0].length) };
}

/** A YAML key that reads back as `text` whatever it contains. */
const keyText = (text: string) => (/^[A-Za-z][A-Za-z0-9_./-]*$/.test(text) && !/^(true|false|null|yes|no|on|off|y|n)$/i.test(text) ? text : JSON.stringify(text));

/** Splits a one-line flow mapping from what follows it; undefined when it does not close on the line. */
function flowValue(rest: string): { value: any; tail: string } | undefined {
  const at = rest.indexOf("{");
  let depth = 0, quote = "";
  for (let i = at; i < rest.length; i++) {
    const c = rest[i];
    if (quote) { if (c === "\\" && quote === '"') i++; else if (c === quote) quote = ""; continue; }
    if (c === '"' || c === "'") quote = c;
    else if (c === "{" || c === "[") depth++;
    else if ((c === "}" || c === "]") && --depth === 0) {
      try { return { value: YAML.parse(rest.slice(at, i + 1)), tail: rest.slice(i + 1) }; } catch { return undefined; }
    }
  }
  return undefined;
}

/** `text` with `path` set to `value` (undefined: removed, with every mapping that leaves empty); undefined = cannot edit. */
export function editYaml(text: string, keys: string[], value: number | undefined): string | undefined {
  const eol = text.includes("\r\n") ? "\r\n" : "\n";
  const lines = text.split(/\r?\n/);
  const parsed = lines.map(readLine);
  // Each found key: its line and the end of its block (the first later line that is not deeper).
  const found: { line: number; end: number }[] = [];
  let from = 0, end = lines.length, parentIndent = -1, step = 2;
  for (let depth = 0; depth < keys.length; depth++) {
    let indent = -1, line = -1;
    for (let i = from; i < end; i++) {
      const l = parsed[i];
      if (l.blank || l.indent <= parentIndent || (depth === 0 && /^(---|\.\.\.|%)/.test(lines[i]))) continue;
      if (indent < 0) indent = l.indent;
      if (l.indent === indent && l.key === keys[depth]) { line = i; break; }
    }
    if (depth > 0 && indent > parentIndent) step = indent - parentIndent;
    if (line < 0) {
      if (value === undefined) return text;
      // Missing from here on: a new block after the parent's last own line.
      const pad = indent >= 0 ? indent : depth === 0 ? 0 : parentIndent + step;
      let at = end;
      while (at > from && (parsed[at - 1].blank || lines[at - 1].startsWith("..."))) at--;
      const block = keys.slice(depth).map((k, i, a) => " ".repeat(pad + i * step) + keyText(k) + ":" + (i === a.length - 1 ? ` ${value}` : ""));
      lines.splice(at, 0, ...block);
      return lines.join(eol) + (lines[lines.length - 1] === "" ? "" : eol);
    }
    let stop = line + 1;
    while (stop < end && (parsed[stop].blank || parsed[stop].indent > parsed[line].indent)) stop++;
    found.push({ line, end: stop });
    const { rest = "", head = "" } = parsed[line];
    if (depth === keys.length - 1) {
      if (value !== undefined) {
        const m = /^(\s*)([^\s#][^\s]*)?(\s+#.*|\s*)$/.exec(rest);
        if (!m) return undefined;
        lines[line] = `${head} ${value}${m[3].trimEnd()}`;
        return lines.join(eol);
      }
      break;
    }
    const scalar = rest.replace(/(^|\s)#.*$/, "").trim();
    if (scalar.startsWith("{") && !/^\{\s*\}$/.test(scalar)) {
      const flow = flowValue(rest);
      if (!flow || !isObj(flow.value)) return undefined;
      const left = keys.slice(depth + 1);
      if (value === undefined) { if (!removeIn(flow.value, left)) return text; } else setIn(flow.value, left, value);
      if (Object.keys(flow.value).length) { lines[line] = `${head} ${JSON.stringify(flow.value)}${flow.tail}`; return lines.join(eol); }
      break;
    }
    if (scalar && !/^(\{\s*\}|~|null)$/.test(scalar)) return undefined;
    // An empty value gets children, so it must not stay on the key's line.
    if (scalar) { const comment = /(^|\s)#.*$/.exec(rest)?.[0].trim(); lines[line] = head + (comment ? ` ${comment}` : ""); parsed[line] = readLine(lines[line]); }
    from = line + 1; end = stop; parentIndent = parsed[line].indent;
  }
  // Removal: the key's line, then every mapping above it that has no other key left. Comments stay.
  const gone = new Set<number>();
  for (let d = found.length - 1; d >= 0; d--) {
    const { line, end: stop } = found[d];
    let others = false;
    for (let i = line + 1; i < stop; i++) if (!parsed[i].blank && !gone.has(i)) { others = true; break; }
    if (others) break;
    gone.add(line);
  }
  return lines.filter((_, i) => !gone.has(i)).join(eol);
}

function setIn(root: Record<string, any>, keys: string[], value: number) {
  let at = root;
  for (const k of keys.slice(0, -1)) {
    const next = own(at, k);
    if (next === undefined || next === null) Object.defineProperty(at, k, { value: {}, enumerable: true, configurable: true, writable: true });
    else if (!isObj(next)) throw new Error("not a mapping");
    at = at[k];
  }
  at[keys[keys.length - 1]] = value;
}

/** Removes `keys` and every mapping left empty by that; false when it was not there. */
function removeIn(root: Record<string, any>, keys: string[]): boolean {
  const trail = [root];
  for (const k of keys.slice(0, -1)) { const next = own(trail[trail.length - 1], k); if (!isObj(next)) return false; trail.push(next); }
  if (own(trail[trail.length - 1], keys[keys.length - 1]) === undefined) return false;
  for (let i = keys.length - 1; i >= 0; i--) { delete trail[i][keys[i]]; if (Object.keys(trail[i]).length) break; }
  return true;
}

// ---------------------------------------------------------------- models.yml

const windowPath = (provider: string, id: string) => ["providers", provider, "modelOverrides", id, "contextWindow"];

async function modelsConfig() {
  return (await import("@oh-my-pi/pi-coding-agent/config/models-config")).ModelsConfigFile as any;
}

/** The file omp reads (`models.yml`, or an existing `models.yaml`), and its text. */
async function modelsFile(): Promise<{ file: string; source: string }> {
  const base: string = (await modelsConfig()).path();
  for (const file of [base, base.replace(/\.yml$/, ".yaml")]) {
    try { return { file, source: fs.readFileSync(file, "utf8") }; } catch (e: any) { if (e?.code !== "ENOENT") throw e; }
  }
  return { file: base, source: "" };
}

async function saveWindow(r: any): Promise<string | null> {
  const { file, source } = await modelsFile();
  let before: any;
  try { before = YAML.parse(source) ?? {}; } catch (e) { throw new Error(`${path.basename(file)} is not valid YAML, nothing was changed: ${message(e)}`); }
  if (!isObj(before)) throw byHand(file);
  const keys = windowPath(r.provider, r.id);
  const value: number | undefined = r.tokens ?? undefined;
  const want = structuredClone(before);
  try {
    if (value === undefined) { if (!removeIn(want, keys)) return null; } else setIn(want, keys, value);
  } catch { throw byHand(file); }
  const next = editYaml(source, keys, value);
  let after: any;
  try { after = next === undefined ? undefined : YAML.parse(next) ?? {}; } catch {}
  if (next === undefined || !Bun.deepEquals(after, want, true)) throw byHand(file);
  if (next === source) return null;

  const target = source ? fs.realpathSync(file) : file;
  const mode = source ? fs.statSync(target).mode & 0o777 : 0o600;
  fs.mkdirSync(path.dirname(target), { recursive: true });
  // omp's loader takes only its own file extensions.
  const draft = path.join(path.dirname(target), `.ompdeck-models-${process.pid}.yml`);
  try {
    fs.writeFileSync(draft, next, { mode, flag: "wx" });
    fs.chmodSync(draft, mode);
    const loaded = (await modelsConfig()).relocate(draft).tryLoad();
    if (loaded?.status === "error") throw new Error(`omp refuses this limit: ${message(loaded.error).replaceAll(draft, path.basename(file))}`);
    let backup: string | null = null;
    if (source) {
      const dir = String(r.backupDir);
      fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
      const copies = () => fs.readdirSync(dir).filter((n) => /^models-.*\.yml$/.test(n)).sort();
      backup = path.join(dir, `models-${new Date().toISOString().replace(/[:.]/g, "-")}.yml`);
      fs.writeFileSync(backup, source, { mode: 0o600 });
      for (const old of copies().slice(0, -KEEP_BACKUPS)) try { fs.unlinkSync(path.join(dir, old)); } catch {}
      if (fs.readFileSync(target, "utf8") !== source) throw new Error(`${path.basename(file)} changed meanwhile, nothing was saved. Try again.`);
    }
    fs.renameSync(draft, target);
    return backup;
  } finally { try { fs.unlinkSync(draft); } catch {} }
}

// ---------------------------------------------------------------- omp's numbers

async function limitsReader(ctx: any) {
  const point = await import("@oh-my-pi/pi-coding-agent/session/model-compaction-threshold");
  const { settings } = await import("@oh-my-pi/pi-coding-agent/config/settings");
  const { ModelRegistry } = await import("@oh-my-pi/pi-coding-agent/config/model-registry");
  let config: any;
  try { config = YAML.parse((await modelsFile()).source); } catch {}
  let bare: any;
  try { bare = new (ModelRegistry as any)(ctx.modelRegistry.authStorage, undefined, { ignoreLocalModelConfig: true, settings }); } catch {}
  return (model: any) => {
    const p = point.describeModelCompactionPoint(settings, model);
    const ownWindow = windowPath(model.provider, model.id).reduce<any>(own, config);
    const catalog = bare?.find(model.provider, model.id)?.contextWindow;
    return {
      tokens: p.tokens === undefined ? undefined : Math.round(p.tokens), basis: p.basis, source: p.source, own: p.draft,
      window: model.contextWindow ?? undefined,
      ownWindow: typeof ownWindow === "number" ? ownWindow : undefined,
      catalogWindow: typeof catalog === "number" ? catalog : undefined,
    };
  };
}

async function run(ctx: any): Promise<object> {
  const registry = ctx.modelRegistry;
  if (!REQ) {
    const read = await limitsReader(ctx);
    const models: Record<string, object> = {};
    for (const m of registry.getAvailable()) try { models[`${m.provider}/${m.id}`] = read(m); } catch {}
    return { ok: true, models };
  }
  const r = JSON.parse(REQ);
  const model = registry.find(r.provider, r.id);
  if (!model) throw new Error(`omp does not know ${r.provider}/${r.id}`);
  if (r.op === "compact") {
    const { setModelCompactionPoint } = await import("@oh-my-pi/pi-coding-agent/session/model-compaction-threshold");
    const { settings } = await import("@oh-my-pi/pi-coding-agent/config/settings");
    const tiers = registry.contextWindowTiers?.(model);
    const saved = setModelCompactionPoint(settings, model, String(r.input), { tiers, confirmed: r.confirmed === true });
    if (saved.kind === "confirm") return { ok: true, confirm: saved.message };
    await settings.flush();
    // The entry can move the model to its extended window.
    await registry.reapplyModelPolicies();
    return { ok: true, limits: (await limitsReader(ctx))(registry.find(r.provider, r.id) ?? model) };
  }
  if (r.op === "window") {
    if (r.tokens !== null && !(Number.isSafeInteger(r.tokens) && r.tokens > 0)) throw new Error("The context window must be a whole number of tokens");
    const backup = await saveWindow(r);
    await registry.reapplyModelPolicies();
    return { ok: true, limits: (await limitsReader(ctx))(registry.find(r.provider, r.id) ?? model), backup };
  }
  throw new Error(`unknown op ${r.op}`);
}

export default function ompdeckLimits(api: any) {
  if (!OUT) return; // not launched by OmpDeck -> inert
  api.on("session_start", async (_event: unknown, ctx: any) => {
    let out: object;
    try { out = await run(ctx); } catch (e) { out = { ok: false, error: message(e) }; }
    // The reader polls for the file: it must appear complete.
    try { fs.writeFileSync(`${OUT}.tmp`, JSON.stringify(out)); fs.renameSync(`${OUT}.tmp`, OUT); } catch {}
  });
}
