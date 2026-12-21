// Loaded only by ompdeck-ctl. Keep omp's conversation conversion, credential routing,
// tokenizer fit check, journaling, document validation and commit/cancellation paths.
import { AsyncLocalStorage } from "node:async_hooks";
import { readFile } from "node:fs/promises";
import { AgentRegistry } from "@oh-my-pi/pi-coding-agent/registry/agent-registry";
import { AgentSession } from "@oh-my-pi/pi-coding-agent/session/agent-session";
import { SessionHandoff } from "@oh-my-pi/pi-coding-agent/session/compaction/handoff";
import { cfgOffline } from "@oh-my-pi/pi-coding-agent/config/auxiliary-model-policy";
import { clampThinkingLevelForModel, defaultSupportedEffort, minimumSupportedEffort } from "@oh-my-pi/pi-catalog/model-thinking";
import { STANDARD_EFFORTS, type Model } from "@oh-my-pi/pi-ai";
import { CompactionCancelledError } from "@oh-my-pi/pi-agent-core/compaction";
import type { AgentMessage } from "@oh-my-pi/pi-agent-core";

function checkCancelled(signal: AbortSignal) {
  if (signal.aborted) throw new CompactionCancelledError(undefined, { cause: signal.reason });
}

type Target = { model: string; effort: string | null };
type Rule = { targets: Target[]; session_fallback: boolean; full: boolean };
type Recovery = { restored: number; texts: Set<string>; matched?: number; unavailable?: boolean };
type Attempt = {
  model: Model;
  registry: AgentSession["modelRegistry"];
  requested: string | null;
  recovery?: Recovery;
  converted?: boolean;
  owner?: AgentSession;
  level?: AgentSession["thinkingLevel"];
  pending: boolean;
};

// "Off" is a request, not always the wire level. Let omp apply its provider
// policy and name the catalog floor when that provider cannot disable thinking.
function effortLabel(model: Model, level: Attempt["level"]) {
  if (!model.reasoning) return "off";
  if (level && level !== "off" && level !== "inherit") return level;
  if (model.thinking?.requiresEffort && !model.thinking.suppressWhenOff) {
    return defaultSupportedEffort(model) ?? "provider default";
  }
  if (level === "off" && model.compat && "reasoningDisableMode" in model.compat &&
      model.compat.reasoningDisableMode === "lowest-effort") {
    return minimumSupportedEffort(model) ?? "provider minimum";
  }
  return level ?? "provider default";
}

async function ruleFor(file: string, source: string): Promise<Rule | undefined> {
  const text = await readFile(file, "utf8");
  const data = /^# ompdeck-handoff: (.+)$/m.exec(text)?.[1];
  if (!data) return;
  const rules = JSON.parse(data);
  if (!Object.hasOwn(rules, source)) return;
  const rule = rules[source];
  if (!Array.isArray(rule?.targets) || typeof rule.session_fallback !== "boolean" ||
      !rule.targets.every((t: Target) => typeof t?.model === "string" &&
        (t.effort === null || t.effort === "off" || STANDARD_EFFORTS.some(l => l === t.effort)))) {
    throw new Error("Invalid OmpDeck handoff rule for " + source);
  }
  return rule.targets.length ? { ...rule, full: /^# ompdeck-handoff-full-context$/m.test(text) } : undefined;
}

// The driver's private host owns the actual session. Work on its request snapshot,
// never a registry neighbour's history. Shake projects edits onto copies at the
// same branch positions. Replace only those copies still present in the snapshot:
// no sibling branches, pre-clear/compacted history or pending speculative tail.
function recover(session: AgentSession, snapshot: AgentMessage[], info: Recovery): AgentMessage[] {
  const manager = session.sessionManager;
  const raw = manager.getBranchView?.() ?? manager.getBranch?.();
  const projected = manager.getModelBranchView?.() ?? manager.getModelBranch?.();
  if (!raw || !projected || raw.length !== projected.length) {
    info.unavailable = true;
    return snapshot;
  }
  if (raw === projected) return snapshot;
  const originals = new Map<AgentMessage, AgentMessage>();
  // Custom entries are materialized as fresh messages; match only unambiguous
  // type/time pairs and verify the projected content before restoring them.
  const custom = new Map<string, number>();
  for (let i = 0; i < raw.length; ++i) {
    const a = raw[i], b = projected[i];
    if (a.type === "custom_message") {
      const key = `${a.customType}:${Date.parse(a.timestamp)}`;
      custom.set(key, custom.has(key) ? -1 : i);
    }
    if (a === b || a.id !== b.id || a.type !== "message" || b.type !== "message") continue;
    if ("content" in a.message && "content" in b.message && a.message.content !== b.message.content) {
      originals.set(b.message, a.message);
    }
  }
  let result: AgentMessage[] | undefined;
  for (let i = 0; i < snapshot.length; ++i) {
    const current = snapshot[i];
    let original = originals.get(current);
    if (current.role === "custom" && !original) {
      const pos = custom.get(`${current.customType}:${current.timestamp}`);
      if (pos !== undefined && pos >= 0) {
        const a = raw[pos], b = projected[pos];
        if (a !== b && a.id === b.id && a.type === "custom_message" && b.type === "custom_message" &&
            b.content === current.content && a.content !== b.content) {
          original = { ...current, content: a.content, excludeFromContext: a.excludeFromContext };
        }
      }
    }
    if (!original) continue;
    (result ??= snapshot.slice())[i] = original;
    info.restored++;
    if ("content" in original && "content" in current) {
      if (typeof original.content === "string") {
        if (original.content) info.texts.add(original.content);
      } else if (Array.isArray(original.content)) {
        const kept = Array.isArray(current.content) ? new Set<unknown>(current.content) : undefined;
        for (const block of original.content) {
          if (kept?.has(block)) continue;
          const text = block.type === "thinking" ? block.thinking : block.type === "text" ? block.text : "";
          if (text) info.texts.add(text);
        }
      }
    }
  }
  return result ?? snapshot;
}

// Observe the final payload without serializing it, logging text, or changing
// provider exclusions. Exact matches are evidence of inclusion, not of recall.
function observePayload(payload: unknown, info: Recovery) {
  const missing = new Set(info.texts);
  // Most blocks are direct string fields. Bound secondary substring checks
  // for wrapped/merged blocks so a large omitted transcript can't stall send.
  let budget = 16 * 1024 * 1024;
  const seen = new WeakSet<object>();
  function visit(value: unknown, depth: number) {
    if (typeof value === "string") {
      if (missing.delete(value) || !value || budget <= 0) return;
      for (const text of missing) {
        budget -= 1;
        if (value.length >= text.length) {
          budget -= value.length;
          if (value.includes(text)) missing.delete(text);
        }
        if (budget <= 0) break;
      }
    } else if (value && typeof value === "object" && depth < 32 && !ArrayBuffer.isView(value) && !seen.has(value)) {
      seen.add(value);
      for (const key in value) {
        if (!missing.size) break;
        if (Object.hasOwn(value, key)) visit((value as Record<string, unknown>)[key], depth + 1);
      }
    }
  }
  visit(payload, 0);
  info.matched = budget <= 0 && missing.size ? undefined : info.texts.size - missing.size;
}

function report(info?: Recovery) {
  if (!info) return "";
  if (info.unavailable) return " · Full context unavailable";
  let summary = ` · Restored ${info.restored} message${info.restored === 1 ? "" : "s"}`;
  if (info.texts.size) {
    summary += info.matched === undefined ? " · Request text unverified"
      : ` · ${info.matched}/${info.texts.size} restored text blocks matched in request`;
  }
  return summary;
}

export function installHandoff(file: string) {
  const generate = SessionHandoff.prototype.generateDocument;
  const prepare = AgentSession.prototype.prepareConversationRequest;
  const convert = AgentSession.prototype.convertMessagesToLlm;
  const descriptor = Object.getOwnPropertyDescriptor(AgentSession.prototype, "thinkingLevel");
  if (typeof generate !== "function" || typeof prepare !== "function" || !descriptor?.configurable || !descriptor.get ||
      typeof cfgOffline?.get !== "function" || typeof clampThinkingLevelForModel !== "function" ||
      !Array.isArray(STANDARD_EFFORTS) || typeof CompactionCancelledError !== "function") {
    throw new Error("Incompatible omp handoff API");
  }
  // The driver forwards stream options for same-model calls but reads the session
  // level separately for other models. Scope both to this one side request. Never
  // set the session level: speculative generation overlaps ordinary model calls.
  const scope = new AsyncLocalStorage<Attempt>();
  const readLevel = descriptor.get;
  Object.defineProperty(AgentSession.prototype, "thinkingLevel", {
    ...descriptor,
    get(this: AgentSession) {
      const attempt = scope.getStore();
      if (attempt?.pending && attempt.owner === this) {
        attempt.pending = false;
        return attempt.level;
      }
      return readLevel.call(this);
    },
  });
  if (typeof convert === "function") {
    AgentSession.prototype.convertMessagesToLlm = function (messages, signal, model) {
      const attempt = scope.getStore();
      if (attempt?.recovery && !attempt.converted && attempt.model === model) {
        attempt.converted = true;
        messages = recover(this, messages, attempt.recovery);
      }
      return convert.call(this, messages, signal, model);
    };
  }
  AgentSession.prototype.prepareConversationRequest = function (model, context, options) {
    const prepared = prepare.call(this, model, context, options);
    const attempt = scope.getStore();
    if (!attempt || attempt.model !== model || attempt.owner) return prepared;
    attempt.owner = this;
    if (this.modelRegistry !== attempt.registry) throw new Error("Handoff model registry changed");
    if (cfgOffline.get(this.settings) && this.model?.provider !== model.provider) {
      throw new Error("Offline mode restricts handoff to the active provider");
    }
    const info = attempt.recovery;
    if (info && !attempt.converted) info.unavailable = true;
    if (info?.texts.size) {
      const previous = prepared.options.onPayload;
      prepared.options.onPayload = async (payload, ...args) => {
        const replacement = await previous?.(payload, ...args);
        observePayload(replacement ?? payload, info);
        return replacement;
      };
    }
    const requested = attempt.requested ?? this.thinkingLevel;
    const effort = STANDARD_EFFORTS.find(level => level === requested);
    const off = requested === "off" || prepared.options.forceReasoningOff;
    const level = off || !effort ? undefined : clampThinkingLevelForModel(model, effort);
    prepared.options.reasoning = level;
    prepared.options.disableReasoning = !!off;
    attempt.level = off ? "off" : level;
    attempt.pending = true;
    return prepared;
  };

  SessionHandoff.prototype.generateDocument = async function (instructions, options) {
    const source = `${options.model.provider}/${options.model.id}`;
    const rule = await ruleFor(file, source);
    if (!rule || rule.targets.every(t => t.model === source)) {
      return generate.call(this, instructions, options);
    }
    checkCancelled(options.signal);
    const session = AgentRegistry.global().list().find(r =>
      r.session instanceof AgentSession && r.session.model === options.model)?.session;
    if (!(session instanceof AgentSession)) throw new Error(`Handoff: no active session for ${source}`);
    const registry = session.modelRegistry;
    const providers = new Set(rule.targets.map(t => t.model.split("/", 1)[0]));
    const available = registry.getAvailableForProviders?.(providers) ?? registry.getAvailable();
    const failures: string[] = [];
    let triedSession = false;
    for (const [index, target] of rule.targets.entries()) {
      checkCancelled(options.signal);
      // Even an explicit same-model entry uses the original native snapshot,
      // stream options and effort. Only a different model enters the override scope.
      if (target.model === source) {
        if (triedSession) continue;
        triedSession = true;
        if (index === rule.targets.length - 1) return generate.call(this, instructions, options);
        try {
          const document = await generate.call(this, instructions, options);
          if (document) return document;
        } catch (error) {
          if (error instanceof CompactionCancelledError) throw error;
          checkCancelled(options.signal);
        }
        failures.push(`${source} failed`);
        continue;
      }
      const found = available.find(m => `${m.provider}/${m.id}` === target.model);
      if (!found || !registry.hasConfiguredAuth(found) ||
          (cfgOffline.get(session.settings) && found.provider !== options.model.provider)) {
        failures.push(`${target.model} unavailable`);
        continue;
      }
      const model = registry.fitContextWindow(found, session.settings);
      const attempt: Attempt = {
        model, registry, requested: target.effort, pending: false,
        recovery: rule.full ? { restored: 0, texts: new Set() } : undefined,
      };
      let document: string | undefined;
      try {
        // The native driver counts the actual converted snapshot (including tools
        // and handoff prompt) against this model's window before opening a stream.
        document = await scope.run(attempt, () => generate.call(this, instructions, { ...options, model }));
      } catch (error) {
        if (error instanceof CompactionCancelledError) throw error;
        checkCancelled(options.signal);
        const reason = error instanceof Error && error.message.includes("does not fit") ? "context too large" : "failed";
        failures.push(`${target.model} ${reason}`);
        continue;
      } finally {
        attempt.pending = false;
      }
      checkCancelled(options.signal);
      if (!document) {
        failures.push(`${target.model} no valid document`);
        continue;
      }
      const role = index === 0 ? "primary" : `fallback ${index}`;
      (attempt.owner ?? session).emitNotice("info", `Generated by ${target.model} · ${effortLabel(model, attempt.level)} · ${role}${report(attempt.recovery)}`, "Handoff");
      return document;
    }
    checkCancelled(options.signal);
    if (rule.session_fallback && !triedSession) {
      const level = effortLabel(options.model, session.thinkingLevel);
      const document = await generate.call(this, instructions, options);
      if (document) session.emitNotice("info", `Generated by ${source} · ${level} · session fallback`, "Handoff");
      return document;
    }
    const error = `${failures.join("; ")}. ${triedSession ? "Session model already tried." : "Session fallback is disabled."}`;
    if (options.autoTriggered) {
      session.emitNotice("warning", error, "Handoff");
      return undefined; // Let omp try its next configured maintenance method.
    }
    throw new Error(`Handoff: ${error}`);
  };
}
