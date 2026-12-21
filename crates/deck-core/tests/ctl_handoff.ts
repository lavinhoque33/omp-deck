// bun crates/deck-core/tests/ctl_handoff.ts — real omp, no external provider or user store.
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const home = mkdtempSync(join(tmpdir(), "deck-handoff-"));
const agent = join(home, "agent");
mkdirSync(agent);
const calls: string[] = [];
const payloads: string[] = [];
const server = Bun.serve({ hostname: "127.0.0.1", port: 0, async fetch(req) {
  if (req.method !== "POST") return new Response(null, {status:404});
  const {model, reasoning_effort, messages} = await req.json();
  // Ignore catalog capability probes; a handoff must carry the original history.
  if (JSON.stringify(messages).includes("fixture-history")) {
    calls.push(`${model}:${reasoning_effort}`);
    payloads.push(JSON.stringify(messages));
    if (model === "quota") return Response.json({error:{message:"Monthly quota exceeded", code:"insufficient_quota"}},
      {status:429, headers:{"retry-after":"3600", "x-should-retry":"false"}});
  }
  const content = model === "bad" ? "invalid" : `## Goal\nSummary by ${model}`;
  const chunk = {id:"local", object:"chat.completion.chunk", created:1, model,
    choices:[{index:0, delta:{role:"assistant",content},finish_reason:"stop"}]};
  return new Response(`data: ${JSON.stringify(chunk)}\n\ndata: [DONE]\n\n`, {headers:{"Content-Type":"text/event-stream"}});
}});
try {
  const model = (id: string) => ({id, name:id, contextWindow:id === "tiny" ? 128 : 200000, maxTokens:8192,
    input:["text"], reasoning:true, thinking:{mode:"effort", efforts:["low","medium","high","xhigh"]}});
  const provider = {baseUrl:server.url+"v1",api:"openai-completions",apiKey:"local"};
  await Bun.write(join(agent,"models.yml"),JSON.stringify({providers:{
    fixture:{...provider,models:[model("source"),model("alternate"),model("tiny"),model("bad")]},
    other:{...provider,models:[model("target")]},
    limited:{...provider,models:[model("quota")]},
  }}));
  await Bun.write(join(agent,"config.yml"),JSON.stringify({compaction:{enabled:true,methodOrder:["handoff"],
    keepRecentTokens:50,asyncEnabled:true,autoContinue:false,idleEnabled:false,thresholdTokens:120000}}));
  const overlay = join(home,"omp-overlay.yml");
  const probe = join(home,"probe.ts");
  await Bun.write(probe, `
import { AgentRegistry } from "@oh-my-pi/pi-coding-agent";
import { SessionMaintenance } from "@oh-my-pi/pi-coding-agent/session/session-maintenance";
import { SessionHandoff } from "@oh-my-pi/pi-coding-agent/session/compaction/handoff";
import assert from "node:assert/strict";
export default function(api) {
  api.on("session_start", async (_,ctx) => {
    if (ctx.agent.kind !== "main") return;
    const session = AgentRegistry.global().get("Main").session;
    const mode = process.env.SCENARIO;
    const notices = [];
    session.subscribe(e => { if (e.type === "notice") notices.push(e.message); });
    try {
      // Exercise the live maintenance object, not a reconstruction of its host.
      const proto = SessionMaintenance.prototype;
      const getter = Object.getOwnPropertyDescriptor(proto,"autoCompactionEnabled");
      let maintenance, driver;
      Object.defineProperty(proto,"autoCompactionEnabled",{...getter,get(){maintenance=this; return getter.get.call(this);}});
      void session.autoCompactionEnabled;
      Object.defineProperty(proto,"autoCompactionEnabled",getter);
      const generate = SessionHandoff.prototype.generateDocument;
      SessionHandoff.prototype.generateDocument = function(...args){driver=this;return generate.apply(this,args);};
      if (mode !== "manual") {
        const shake = await session.shake("thinking");
        assert.equal(shake.thinkingBlocksDropped,1);
        const reduced = JSON.stringify(session.agent.state.messages);
        assert(!reduced.includes("rollback-FX") && !reduced.includes("manifest-FX") && !reduced.includes("sibling-FX"));
      }
      if (mode === "manual") {
        const result = await session.compact("preserve decisions",{mode:"handoff"});
        assert.match(result.summary,/Summary by target/);
        assert(notices.some(n => n.includes("other/target") && n.includes("xhigh") && n.includes("fallback 4")), JSON.stringify(notices));
        const run = async (targets, fallback=false, signal=new AbortController().signal, source="fixture/source") => {
          const rules = {[source]:{targets:targets.map(([model,effort]) => ({model,effort})),session_fallback:fallback}};
          await Bun.write(process.env.PI_CONFIG_FILES, "# ompdeck-handoff: " + JSON.stringify(rules) + "\\n{}\\n");
          return driver.generateDocument("fixture-history", {model:session.model,signal});
        };
        // Usage and maintenance metadata can still append while the handoff fails.
        const history = () => session.sessionManager.getBranch().filter(e => e.type === "message" || e.type === "compaction").map(e => e.id);
        const before = history();
        await assert.rejects(run([["fixture/tiny",null]]), /context too large/);
        assert.deepEqual(history(),before);
        await assert.rejects(run([["other/target","high"]],true,AbortSignal.abort()), {name:"CompactionCancelledError"});
        await run([["other/target",null]]);
        await run([["other/target","off"]]);
        // Generic OpenAI-compatible providers implement off as their lowest tier.
        assert(notices.some(n => n.includes("other/target · low · primary")),JSON.stringify(notices));
        await run([["fixture/source","low"]]);
        await run([["missing/no-key",null]],true);
        assert(notices.some(n => n.includes("session fallback")));
        await run([["other/target","high"]],false,undefined,"fixture/unlisted");
        await Bun.write(process.env.PI_CONFIG_FILES,"{}\\n");
        await driver.generateDocument("fixture-history",{model:session.model,signal:new AbortController().signal});
      } else if (mode !== "auto" && mode !== "speculative") {
        const result = await session.compact("preserve decisions",{mode:"handoff"});
        assert.match(result.summary,/Summary by /);
        assert.equal(notices.some(n => n.includes("Restored")),mode === "full" || mode === "sameProvider",JSON.stringify(notices));
      } else if (mode === "auto") {
        await maintenance.runAutoCompaction("threshold", false, {methodsOverride:["handoff"],triggerContextTokens:145000,autoContinue:false});
        assert(session.sessionManager.getBranch().some(e => e.type === "compaction" && e.summary.includes("Summary by target")));
      } else {
        assert(maintenance.deferThresholdCompactionToSpeculation(120001,200000));
        await maintenance.speculationCompletion("handoff");
        assert(!session.sessionManager.getBranch().some(e => e.type === "compaction"));
      }
      assert.equal(session.model.id,"source");
      assert.equal(session.thinkingLevel,"medium");
      if (["disabled","unlisted","same","sameFallback"].includes(mode)) {
        assert(!notices.some(n => n.includes("Generated by")),JSON.stringify(notices));
      } else {
        const expected = mode === "last" ? "session fallback" : mode === "sameProvider" ? "fixture/alternate" : "other/target";
        assert(notices.some(n => n.includes(expected)),JSON.stringify(notices));
      }
      console.error("PASS",mode,notices);
    } catch(e) {console.error(e,notices);}
    process.exit(0);
  });
}`);
  const routes: Record<string,string[]> = {
    manual:["missing/no-key","fixture/tiny","limited/quota","fixture/bad","other/target"],
    last:["fixture/tiny"], same:["fixture/source"], sameFallback:["fixture/tiny","fixture/source"],
    sameProvider:["fixture/alternate"],
  };
  for (const mode of ["manual","disabled","unlisted","same","sameFallback","last","sameProvider","full","reduced","auto","speculative"]) {
    const targets = routes[mode] ?? ["fixture/tiny","other/target"];
    const source = mode === "unlisted" ? "fixture/unlisted" : "fixture/source";
    const rules = {[source]:{targets:targets.map(model => ({model, effort:mode === "manual" ? "xhigh" : "high"})),session_fallback:mode==="last"}};
    const full = mode !== "manual" && mode !== "reduced";
    await Bun.write(overlay,mode === "disabled" ? "{}\n" : `${full ? "# ompdeck-handoff-full-context\n" : ""}# ompdeck-handoff: ${JSON.stringify(rules)}\n{}\n`);
    const file = join(home,mode+".jsonl");
    const timestamp = new Date().toISOString();
    const entries: object[] = [{type:"session",version:3,id:mode+"00000001",timestamp,cwd:home}];
    for(let i=0;i<6;i++) entries.push({type:"message",id:`m${i}`,parentId:i?`m${i-1}`:null,timestamp,
      message:{role:"user",content:"fixture-history " + "data ".repeat(400),timestamp:Date.now()}});
    if (mode !== "manual") {
      const toolCallId = "call_fixture";
      const text = "manifest-FX inventory result";
      entries.push(
        {type:"message",id:"sibling",parentId:"m5",timestamp,message:{role:"user",content:"sibling-FX",timestamp:1}},
        {type:"message",id:"answer",parentId:"m5",timestamp,message:{role:"assistant",provider:"fixture",api:"openai-completions",model:"source",
          content:[{type:"thinking",thinking:"rollback-FX decision",summary:true},{type:"text",text:"visible-FX"},
            {type:"toolCall",id:toolCallId,name:"read",arguments:{path:"manifest"}}],
          stopReason:"toolUse",timestamp:2,usage:{input:200,output:30,totalTokens:230,cacheRead:0,cacheWrite:0,cost:{input:0,output:0,total:0,cacheRead:0,cacheWrite:0}}}},
        {type:"message",id:"result",parentId:"answer",timestamp,message:{role:"toolResult",toolCallId,toolName:"read",
          content:[{type:"text",text}],isError:false,timestamp:3}},
        {type:"custom",id:"trim",parentId:"result",timestamp,customType:"shake-delta-v1",data:{at:4,ops:[{
          kind:"toolResult",entryId:"result",toolCallId,digest:Bun.hash.wyhash(text,0n).toString(16),level:"elide",
          replacement:"Reduced result",replacementTokens:2}]}},
        {type:"message",id:"latest",parentId:"trim",timestamp,message:{role:"user",content:"Keep fixture-history labels.",timestamp:5}},
      );
    }
    await Bun.write(file,entries.map(e=>JSON.stringify(e)).join("\n")+"\n");
    const proc = Bun.spawn([process.env.OMPDECK_TEST_OMP ?? "omp","--mode","rpc","--resume",file,"--model","fixture/source:medium",
      "-e",fileURLToPath(new URL("../assets/ompdeck-ctl.ts",import.meta.url)),"-e",probe],{
      cwd:home,env:{PATH:process.env.PATH,HOME:home,SCENARIO:mode,PI_CODING_AGENT_DIR:agent,PI_CONFIG_FILES:overlay,
        OMPDECK_CTL_DIR:home,OMPDECK_CTL_LOG:join(home,"ctl.log"),XDG_CONFIG_HOME:home,XDG_STATE_HOME:home,XDG_CACHE_HOME:home,XDG_DATA_HOME:home},
      stdin:"pipe",stdout:"ignore",stderr:"pipe",timeout:30000});
    const err = await new Response(proc.stderr).text();
    assert.equal(await proc.exited,0,err);
    if (!err.includes("PASS "+mode)) throw new Error(`${err}\n${calls}\n${await Bun.file(join(home,"ctl.log")).text()}`);
    const native = ["disabled","unlisted","same","sameFallback","last"].includes(mode);
    const expected = native ? "source:medium" : mode === "sameProvider" ? "alternate:high" : "target:high";
    assert.deepEqual(calls.splice(0),mode === "manual" ? ["quota:xhigh","bad:xhigh","target:xhigh","target:medium","target:low","source:medium","source:medium","source:medium","source:medium"] : [expected],mode);
    if (mode !== "manual") {
      const body = payloads[0];
      assert(body.includes("visible-FX") && !body.includes("sibling-FX"), mode);
      assert.equal(body.includes("manifest-FX"),full && !native,mode+" tool result");
      assert.equal(body.includes("rollback-FX"),full && !native,mode+" thinking");
    }
    payloads.length = 0;
  }
} finally {
  server.stop(true);
  rmSync(home,{recursive:true,force:true});
}
