// bun crates/deck-core/tests/ctl_effort.ts — real omp with parent effort ceiling, loopback models only.
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const home = mkdtempSync(join(tmpdir(), "deck-effort-"));
const agent = join(home, "agent");
mkdirSync(agent);
const calls: string[] = [];
const server = Bun.serve({ hostname: "127.0.0.1", port: 0, async fetch(req) {
  if (req.method !== "POST") return new Response(null, {status:404});
  const {model, reasoning_effort, messages} = await req.json();
  // OMP probes the provider's supported efforts separately before dispatch.
  if (JSON.stringify(messages).includes("Reply done")) {
    calls.push(`${model}:${reasoning_effort}`);
    if (model.startsWith("quota")) return Response.json({
      error: {message: "Monthly quota exceeded", code: "insufficient_quota", type: "insufficient_quota"},
    }, {status: 429, headers: {"retry-after":"3600", "x-should-retry":"false"}});
  }
  const chunk = {id: "local", object: "chat.completion.chunk", created: 1, model, choices: [{index: 0, delta: {role: "assistant", content: "done"}, finish_reason: "stop"}]};
  return new Response(`data: ${JSON.stringify(chunk)}\n\ndata: [DONE]\n\n`, {headers: {"Content-Type": "text/event-stream"}});
}});
try {
  const models = ["quota", "full", "limited"].map(id => ({id, name: id, reasoning: true, input: ["text"], contextWindow: 200000, maxTokens: 4096,
    thinking: {mode: "effort", efforts: id === "full" ? ["low", "medium", "high", "xhigh", "max"] : ["low", "high"]}}));
  const provider = {baseUrl: server.url + "v1", api: "openai-completions", apiKey: "local"};
  await Bun.write(join(agent, "models.yml"), JSON.stringify({providers: {
    fixture: {...provider, models: models.slice(1)},
    exhausted: {...provider, models: [models[0]]},
    capped: {...provider, models: [{...models[0], id: "quota-cap"}]},
    bare: {...provider, models: [{...models[0], id: "quota-bare"}]},
  }}));
  mkdirSync(join(agent, "agents"));
  await Bun.write(join(agent, "agents", "solo.md"), `---
name: solo
description: Local effort test
model: fixture/full:xhigh
blocking: true
tools: []
---
Reply done.
`);
  await Bun.write(join(agent, "agents", "defined.md"), `---
name: defined
description: Explicit level without a suffix
model: fixture/full
thinkingLevel: high
blocking: true
tools: []
---
Reply done.
`);
  const overlay = join(home, "omp-overlay.yml");
  await Bun.write(overlay, "# ompdeck-subagents: honor-effort\n{}\n");
  const probe = join(home, "probe.ts");
  await Bun.write(probe, `
import {AgentRegistry, runSubprocess, Settings} from "@oh-my-pi/pi-coding-agent";
export default function(api) {
  api.on("session_start", async (_,ctx) => {
    if (ctx.agent.kind !== "main") return;
    try {
    const task = AgentRegistry.global().get("Main").session.getToolByName("task");
    for (const agent of ["solo", "defined"]) {
      const result = await task.execute(agent, {context:"Local fixture", tasks:[{agent, name:agent, task:"Reply done", solutionSpace:"fixed"}]});
      if (result.isError) throw new Error(JSON.stringify(result.content));
    }
    for (const [id, model, overrides, effort, parent = api.getThinkingLevel()] of ${JSON.stringify([
      ["Retry", ["exhausted/quota:high", "fixture/missing:max", "fixture/full:xhigh"]],
      ["CappedRetry", ["capped/quota-cap:high", "fixture/full:max"], {"task.maxEffortByModel":{"fixture/full":"low"}}],
      ["BareRetry", ["bare/quota-bare:high", "fixture/full"]],
      ["Max", ["fixture/full:max", "fixture/limited"]],
      ["Low", ["fixture/full:low", "fixture/limited"]],
      ["Limit", ["fixture/full:max", "fixture/limited"], {"task.maxEffort":"high"}],
      ["Pattern", ["fixture/full:xhigh", "fixture/limited"], {"task.maxEffortByModel":{"fixture/full":"low"}}],
      ["Floor", ["fixture/limited:max", "fixture/full"]],
      ["Bare", ["fixture/full", "fixture/limited"]],
      ["Hint", ["fixture/full:xhigh", "fixture/limited"], {}, "lo"],
      ["Disabled", ["fixture/full:xhigh", "fixture/limited"], {}, null, "off"],
    ])}) {
      const result = await runSubprocess({id, index:0, cwd:process.cwd(), agent:{name:"fixture", source:"project", systemPrompt:"Reply done", tools:[], model},
        modelOverride:model, description:"fixture", task:"Reply done", parentThinkingLevel:parent, thinkingLevel:"high", effort:effort ?? undefined,
        settings:Settings.isolated({"retry.maxRetries":1,"retry.baseDelayMs":10,"retry.maxDelayMs":100,...overrides}), modelRegistry:ctx.modelRegistry,
        artifactsDir:process.cwd(), enableLsp:false, enableIrc:false, enableMCP:false, maxRuntimeMs:10000});
      if (result.exitCode) throw new Error(id + ": " + result.output + result.stderr);
      if (parent === "off" && result.resolvedThinkingLevel !== "off") throw new Error("Expected off, got " + result.resolvedThinkingLevel);
    }
    // Same running parent: switch off, then back on without reloading the extension.
    for (const enabled of [false, true]) {
      await Bun.write(process.env.PI_CONFIG_FILES, enabled ? "# ompdeck-subagents: honor-effort\\n{}\\n" : "{}\\n");
      const result = await task.execute("toggle" + enabled, {context:"Local fixture", tasks:[{agent:"solo", name:enabled ? "Enabled" : "Native", task:"Reply done", solutionSpace:"fixed"}]});
      if (result.isError) throw new Error(JSON.stringify(result.content));
    }
    console.error("parent:",api.getThinkingLevel());
    } catch(e) { console.error(e.stack); }
    process.exit(0);
  });
}`);
  const proc = Bun.spawn([process.env.OMPDECK_TEST_OMP ?? "omp", "--mode", "rpc", "--no-session", "--model", "fixture/full:medium", "-e", new URL("../assets/ompdeck-ctl.ts", import.meta.url).pathname, "-e", probe], {
    cwd: home, env: {PATH:process.env.PATH, HOME:home, PI_CODING_AGENT_DIR:agent, PI_CONFIG_FILES:overlay, OMPDECK_CTL_DIR:home, OMPDECK_CTL_LOG:join(home,"ctl.log"), XDG_CONFIG_HOME:home, XDG_STATE_HOME:home, XDG_CACHE_HOME:home, XDG_DATA_HOME:home},
    stdin:"pipe", stdout:"pipe", stderr:"pipe", timeout:30000,
  });
  const err = (await Promise.all([new Response(proc.stderr).text(), new Response(proc.stdout).text()])).join("\n");
  assert.equal(await proc.exited, 0, err);
  assert.match(err, /parent: medium/, err);
  assert.deepEqual(calls, [
    "full:xhigh", "full:high", // task tool: suffix and definition
    "quota:high", "full:xhigh", // sparse model, then HTTP 429 and an unavailable middle selector
    "quota-cap:high", "full:low", // fallback-specific cap
    "quota-bare:high", "full:medium", // unspecified fallback retains parent ceiling
    "full:max", "full:low", // explicit above and below parent
    "full:high", "full:low", // global and model-specific operator limits
    "limited:high", "full:medium", "full:low", // capability, unspecified selector, caller hint
    "full:low", // OMP's wire floor for off on this reasoning model
    "full:medium", "full:xhigh", // native, then configured again
  ]);
} finally {
  server.stop(true);
  rmSync(home, {recursive:true, force:true});
}
