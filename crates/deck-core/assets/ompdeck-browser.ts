// Loaded only by ompdeck-ctl. Shows the pages omp's browser tool has open to OmpDeck and passes the user's input to them,
// next to the agent that drives them: omp's own state, sessions and settings are read, never replaced.
//
// A page is looked at only while somebody asks for pictures (`frame`, a long poll): LINGER after the last question its view
// ends and detaches. omp's WebKit has no push, so it is asked for a picture again and again, less often while the page is
// still; Chromium sends one per change and waits until the last ones were taken.
import * as supervisor from "@oh-my-pi/pi-coding-agent/tools/browser/tab-supervisor";

type Rec = Record<string, any>;
/** The parts of omp's `TabSession` used here. */
type Tab = {
  name: string; targetId: string; state: string; backend: string; kindTag: string; browser: Rec; ternTab?: Rec;
  info?: { url?: string; title?: string }; pending?: Map<unknown, unknown>;
  ownerAgentId?: string; lastActivityAt: number; frozen: boolean; workerExitNotice?: string;
};
/** What omp's own calls on a tab want to know of the session they are made for. */
type Host = () => { cwd: string; settings: unknown } | undefined;
type Dialog = { kind: string; message: string; default: string };
/** A field's open list, where the field is, and what it offers; a date or color picker offers nothing. */
type List = {
  x: number; y: number; width: number; height: number;
  options: { n: number; text: string; group: string; disabled: boolean; selected: boolean }[];
};
export type Step =
  | { type: "mouse"; action: "move" | "down" | "up"; x: number; y: number; button?: Button; clicks?: number; mods?: Mod[] }
  | { type: "wheel"; x: number; y: number; dx: number; dy: number; mods?: Mod[] }
  | { type: "key"; key: string; code?: string; vk?: number; text?: string; mods?: Mod[] }
  | { type: "text"; text: string };
type Button = "left" | "middle" | "right";
type Mod = "shift" | "ctrl" | "alt" | "meta";

/** Shortest time between two pictures of a page. */
const PERIOD = 66;
/** Longest time between two looks at a page that does not change, and while the agent works on it. */
const QUIET = 500, QUIET_BUSY = 150;
/** How long a view outlives the last question for it. */
const LINGER = 3000;
const QUALITY = 80;
const MAX_STEPS = 512, MAX_TEXT = 1024 * 1024;
const BUTTONS: Record<Button, number> = { left: 1, right: 2, middle: 4 };
const MODS: Record<Mod, number> = { alt: 1, ctrl: 2, meta: 4, shift: 8 };

const lib = supervisor as Rec;
/** Whether this omp has what the live view needs. */
export const available = typeof lib.getTabsMapForTest === "function"
  || typeof lib.listTabs === "function" && typeof lib.getTab === "function";

/** Not `listTabs()` when avoidable: it closes tabs whose page is gone, which is omp's business. */
function tabs(): Tab[] {
  const all: (Tab | undefined)[] = typeof lib.getTabsMapForTest === "function"
    ? [...lib.getTabsMapForTest().values()]
    : lib.listTabs().map((t: { name: string }) => lib.getTab(t.name));
  return all.filter((t): t is Tab => t?.state === "alive");
}

/** Pages of a browser omp started itself. The others are the user's own windows or panes, already on a screen. */
const live = (tab: Tab) => tab.backend === "webkit" ? !!tab.browser?.webkit?.client && !!tab.ternTab
  : tab.backend === "worker" && tab.kindTag === "headless" && !!tab.browser?.browser;

const ids = new WeakMap<object, number>();
let lastId = 0;
/** Names one opened page: a page opened again under the same name is another one. */
const idOf = (tab: Tab): number => {
  let id = ids.get(tab);
  if (id === undefined) ids.set(tab, id = ++lastId);
  return id;
};

const text = (value: unknown, max = 4096) => typeof value === "string" ? value.slice(0, max) : "";
/** `p`'s value, or undefined once `ms` have passed; a failure still throws. */
const within = <T>(p: Promise<T>, ms: number): Promise<T | undefined> => {
  const { promise, resolve } = Promise.withResolvers<undefined>();
  const timer = setTimeout(resolve, ms);
  return Promise.race([p, promise]).finally(() => clearTimeout(timer));
};

/** The focused element `a`, also inside a frame or a component; its document `d`; where that starts in the page. */
const FOCUSED = `
  let d = document, a = d.activeElement, x = 0, y = 0;
  for (;;) {
    let next = null;
    try { next = a && (a.contentDocument || a.shadowRoot); } catch {}
    if (!next) break;
    if (next.getSelection || next.nodeType === 9) d = next;
    if (!next.activeElement || next.activeElement === a) break;
    if (next.nodeType === 9) { const r = a.getBoundingClientRect(); x += r.x + a.clientLeft; y += r.y + a.clientTop; }
    a = next.activeElement;
  }`;
/** The text selected in the page or in its focused field; never a password. */
const SELECTION = `function(){${FOCUSED}
  if (a && (a.tagName === "TEXTAREA" || a.tagName === "INPUT")) {
    if (a.type === "password") return "";
    let from = null, to = null;
    try { from = a.selectionStart; to = a.selectionEnd; } catch {}
    if (typeof from === "number" && to > from) return a.value.slice(from, to);
  }
  return String((d.getSelection ? d : document).getSelection() || "");
}`;
/**
 * The focused field's {@link List} when its engine has it open, or when the user opened it: they pressed at \`how\`, or
 * with a key (\`true\`). Null for one the page draws itself.
 */
const LIST = `function(how){${FOCUSED}
  if (!a || a.tagName !== "SELECT" && a.tagName !== "INPUT") return null;
  let native = false;
  try { native = a.matches(":open"); } catch {}
  const r = a.getBoundingClientRect(), options = [];
  const meant = a.tagName === "SELECT" && !a.disabled && !a.multiple && a.size <= 1 && (how === true
    || how[0] >= x + r.x && how[0] < x + r.right && how[1] >= y + r.y && how[1] < y + r.bottom);
  if (!native && !meant || getComputedStyle(a).appearance === "base-select") return null;
  if (a.tagName === "SELECT") {
    for (let n = 0; n < Math.min(a.options.length, 2000); n++) {
      const o = a.options[n], g = o.parentElement?.tagName === "OPTGROUP" ? o.parentElement : null;
      if (!o.hidden) options.push({
        n, text: (o.label || o.text).trim().slice(0, 200), group: g ? g.label.slice(0, 200) : "",
        disabled: o.disabled || !!g?.disabled, selected: o.selected,
      });
    }
    if (!options.length) return null;
  }
  return { native, list: { x: x + r.x, y: y + r.y, width: r.width, height: r.height, options } };
}`;
/** Picks the focused list's option \`n\` and tells the page, as a pick by hand does. */
const PICK = `function(n){${FOCUSED}
  if (a?.tagName !== "SELECT" || !a.options[n]) return false;
  if (a.selectedIndex !== n) {
    a.selectedIndex = n;
    a.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    a.dispatchEvent(new Event("change", { bubbles: true }));
  }
  return true;
}`;
/** Whether a key opens a focused field's list. */
const opens = (key: string, mods: Mod[] = []) => key === " " || key === "F4" || mods.includes("alt") && (key === "ArrowDown" || key === "ArrowUp");

/** One count for all views: a view that starts again never repeats a number a viewer has. */
let count = 0;

abstract class View {
  /** Moves with everything a viewer can see; `shot` with the pictures, 0 while there is none. */
  seq = ++count;
  shot = 0;
  #picture = "";
  page = { url: "", title: "", loading: false, back: false, forward: false, width: 0, height: 0 };
  dialog: Dialog | null = null;
  /** The last window the page wanted to open; omp's browsers show none. */
  popup: { n: number; url: string } | null = null;
  /** The open list, when the pictures do not have it. */
  list: List | null = null;
  error = "";
  protected ended = false;
  #busy = false;
  #thawed = false;
  #asked = Date.now();
  #waiters = new Set<() => void>();
  #demand?: () => void;
  #nap?: () => void;
  #question?: () => void;
  protected quiet = PERIOD;

  constructor(readonly tab: Tab) {
    const { url, title } = known(tab);
    this.page.url = text(url);
    this.page.title = text(title, 300);
    this.#busy = !!tab.pending?.size;
  }

  /** Brings the view up to date. */
  protected abstract look(): Promise<void>;
  /** The picture was handed out: the engine may send the next one. */
  protected taken(): void {}
  protected abstract end(): Promise<void>;
  protected abstract send(steps: Step[]): Promise<void>;
  protected abstract go(where: "back" | "forward" | "reload" | "stop"): Promise<void>;
  protected abstract open(url: string): Promise<void>;
  protected abstract decide(accept: boolean, answer?: string): Promise<void>;
  protected abstract selection(): Promise<string>;
  protected async pick(_option: number): Promise<void> { throw new Error("no list is open"); }

  get over() { return this.ended; }

  protected changed() {
    this.seq = ++count;
    for (const wake of [...this.#waiters]) wake();
  }

  /** Takes the picture (base64 JPEG); false when it shows nothing new. */
  protected picture(data: string) {
    if (data === this.#picture) return false;
    this.#picture = data;
    this.shot = ++count;
    this.changed();
    return true;
  }

  /** Takes over what the engine reports about the page. */
  protected update(next: Partial<View["page"]>) {
    const page = { ...this.page, ...next };
    if ((Object.keys(page) as (keyof typeof page)[]).every(k => page[k] === this.page[k])) return;
    this.page = page;
    this.changed();
  }

  protected asks(dialog: Dialog | null) {
    if (!dialog && !this.dialog) return;
    this.dialog = dialog;
    if (dialog) this.#question?.();
    this.changed();
  }

  protected lists(list: List | null) {
    if (JSON.stringify(list) === JSON.stringify(this.list)) return;
    this.list = list;
    this.changed();
  }

  protected wantsWindow(url: string) {
    this.popup = { n: ++count, url };
    this.changed();
  }

  async run() {
    try {
      while (this.tab.state === "alive") {
        if (!this.#waiters.size) {
          const { promise, resolve } = Promise.withResolvers<void>();
          this.#demand = resolve;
          await within(promise, Math.max(0, this.#asked + LINGER - Date.now()));
          this.#demand = undefined;
          if (!this.#waiters.size) { if (Date.now() >= this.#asked + LINGER) break; continue; }
        }
        const started = Date.now();
        this.tab.lastActivityAt = started; // looked at: not idle
        const busy = !!this.tab.pending?.size;
        if (busy !== this.#busy) { this.#busy = busy; this.changed(); }
        let error = "";
        try { await this.look(); } catch (e: any) { error = text(String(e?.message ?? e), 300) || "failed"; this.quiet = QUIET; }
        if (error !== this.error) { this.error = error; this.changed(); }
        const { promise, resolve } = Promise.withResolvers<void>();
        this.#nap = resolve;
        const pause = Math.min(this.quiet, busy ? QUIET_BUSY : QUIET);
        await within(promise, Math.max(0, started + pause - Date.now()));
        this.#nap = undefined;
      }
    } finally {
      this.ended = true;
      this.changed();
      try { await this.end(); } catch {}
      // Awake for the user only: omp freezes its own pages between turns.
      if (this.#thawed && this.tab.state === "alive") { try { await lib.setTabFrozenForTest?.(this.tab, true); } catch {} }
    }
  }

  /** What there is to see, as soon as it is not what the viewer has (`after`), at the latest after `wait`. */
  async frame(after: number, shot: number, wait: number): Promise<Rec> {
    this.#asked = Date.now() + wait;
    if (this.seq === after && !this.ended) {
      const { promise, resolve } = Promise.withResolvers<void>();
      this.#waiters.add(resolve);
      this.#demand?.();
      await within(promise, wait);
      this.#waiters.delete(resolve);
    }
    this.#asked = Date.now();
    if (this.ended) return { gone: true };
    const fresh = this.shot !== shot && !!this.#picture;
    if (fresh) this.taken();
    return {
      id: idOf(this.tab), seq: this.seq, shot: this.shot, ...this.page, busy: this.#busy, error: this.error,
      dialog: this.dialog, popup: this.popup, list: this.list, ...(fresh ? { picture: this.#picture } : {}),
    };
  }

  /** Gets the page ready for the user: omp freezes its Chromium pages between turns. */
  async #touch() {
    this.tab.lastActivityAt = Date.now();
    this.quiet = PERIOD;
    this.#nap?.();
    if (!this.tab.frozen || typeof lib.unfreezeTabSessionForTest !== "function") return;
    if (!await lib.unfreezeTabSessionForTest(this.tab)) throw new Error("the page could not be resumed");
    this.#thawed = true;
  }

  async #act(what: () => Promise<void>) {
    await this.#touch();
    // A question the input raises holds the engine's answer back until it is answered.
    const { promise, resolve } = Promise.withResolvers<void>();
    this.#question = resolve;
    await within(Promise.race([what(), promise]), 2000);
    this.quiet = PERIOD;
    this.#nap?.();
  }

  input(steps: Step[]) { return this.#act(() => this.send(steps)); }
  navigate(go: "back" | "forward" | "reload" | "stop") { return this.#act(() => this.go(go)); }
  visit(url: string) { return this.#act(() => this.open(url)); }
  choose(option: number) { return this.#act(() => this.pick(option)); }
  async answer(accept: boolean, answer?: string) {
    const asked = this.dialog;
    if (!asked) throw new Error("the page asks nothing any more");
    await this.#act(() => this.decide(accept, answer));
    // It may ask the next one already.
    if (this.dialog === asked) this.asks(null);
  }
  async copy(cut: boolean): Promise<string> {
    await this.#touch();
    const copied = text(await within(this.selection(), 2000), MAX_TEXT);
    if (cut && copied) await this.input([{ type: "key", key: "Delete", code: "Delete", vk: 46 }]);
    return copied;
  }
}

/** omp's own WebKit, driven through its host process. */
class WebKitView extends View {
  #cursor = 0;
  #started = false;
  /** Held dialogs seen so far. */
  #held = 0;
  #shooting?: Promise<void>;

  #ask(request: Rec, timeoutMs = 10_000): Promise<any> {
    return this.tab.browser.webkit.client.request({ block: this.tab.ternTab!.block, ...request }, { timeoutMs });
  }

  protected async look() {
    const [state, log] = await Promise.all([this.#ask({ op: "state" }), this.#ask({ op: "events", after: this.#cursor })]);
    const number = (value: unknown) => typeof value === "number" && value > 0 ? value : 0;
    this.update({
      url: text(state?.url), title: text(state?.title, 300), loading: state?.loading === true,
      back: state?.back === true, forward: state?.forward === true, width: number(state?.width), height: number(state?.height),
    });
    let asked: Dialog | undefined;
    for (const event of Array.isArray(log?.events) ? log.events : []) {
      if (typeof event?.seq === "number") this.#cursor = Math.max(this.#cursor, event.seq);
      if (event?.type === "dialog" && (event.handled === null || event.handled === undefined)) {
        asked = { kind: text(event.kind, 40) || "alert", message: text(event.message), default: text(event.default) };
      } else if (event?.type === "newWindow" && this.#started) this.wantsWindow(text(event.url));
    }
    // What happened before anyone looked was perhaps answered long ago: the picture tells.
    const past = !this.#started;
    this.#started = true;
    if (asked && !past) { this.#held++; this.asks(asked); }
    // While a dialog is open the engine draws nothing, and the picture asked for arrives once it is answered.
    this.#shooting ??= this.#shoot().finally(() => { this.#shooting = undefined; });
    await within(this.#shooting, past ? 1000 : 250);
    if (asked && past && this.#shooting) { this.#held++; this.asks(asked); }
  }

  async #shoot() {
    const held = this.#held;
    let shot: any;
    try { shot = await this.#ask({ op: "capture", format: "jpeg", quality: QUALITY, scale: 1 }, 600_000); }
    catch (e) { if (this.dialog || held !== this.#held) return; throw e; }
    if (this.dialog && held === this.#held) this.asks(null);
    if (typeof shot?.data !== "string") return;
    if (this.picture(shot.data)) this.quiet = PERIOD;
    else this.quiet = Math.min(QUIET, this.quiet * 1.4);
  }

  protected async end() { this.#shooting?.catch(() => {}); }

  protected async send(steps: Step[]) {
    const events: Rec[] = [];
    for (const step of steps) {
      if (step.type !== "key") { events.push(step); continue; }
      const { key, code, mods = [] } = step;
      // Keys no keyboard of the engine has are inserted as text.
      if (step.text && !mods.some(m => m !== "shift") && step.text !== "\r" && !/^[\x20-\x7e]$/.test(step.text)) {
        events.push({ type: "text", text: step.text });
        continue;
      }
      for (const action of ["down", "up"]) events.push({ type: "key", action, key, ...(code ? { code } : {}), mods });
    }
    await this.#ask({ op: "input", events });
  }
  protected async go(go: "back" | "forward" | "reload" | "stop") {
    if (go === "stop") await this.#ask({ op: "eval", function: "function(){window.stop()}", args: [], world: "isolated" });
    else await this.#ask({ op: "nav", go });
  }
  protected async open(url: string) { await this.#ask({ op: "goto", url }); }
  // Through omp, which hears of the question first: hearing of it later, it takes the page for blocked.
  protected async decide(accept: boolean, answer?: string) {
    const tab = this.tab.ternTab!;
    await tab.dialog();
    await tab.handleDialog({ accept, ...(answer === undefined ? {} : { text: answer }) });
  }
  protected async selection() {
    return (await this.#ask({ op: "eval", function: SELECTION, args: [], world: "isolated" }))?.value ?? "";
  }
}

/** omp's Chromium, over a DevTools session of our own. */
class ChromiumView extends View {
  #session?: Rec;
  #attaching?: Promise<Rec>;
  #target = "";
  #main = "";
  #acks: number[] = [];
  /** Pictures sent and not acknowledged. From the third on the engine drops what changes, and never sends it later. */
  #flying = 0;
  #missed = false;
  #sentAt = 0;
  #attached = 0;
  #history = 0;
  #pressed = 0;
  #opening?: ReturnType<typeof setTimeout>;
  /** The page has not answered since this session came: it stopped at a question, or hangs. */
  #stuck = false;
  /** The question is an earlier one, which the engine tells only omp's session. */
  #late = false;
  /** How the user may have opened a list just now, and until when it is looked for. */
  #opener?: { how: true | [number, number]; until: number };
  /** The engine has the list open too. After omp froze and resumed a page it opens none any more. */
  #native = false;

  constructor(tab: Tab, private readonly host: Host) { super(tab); }

  /** The session of the page's present target; one attempt at a time. */
  #attach(): Promise<Rec> {
    if (this.#session && this.#target === this.tab.targetId) return Promise.resolve(this.#session);
    return this.#attaching ??= this.#connect().finally(() => { this.#attaching = undefined; });
  }

  async #connect(): Promise<Rec> {
    const tab = this.tab;
    this.#drop();
    const target = tab.browser.browser.targets().find((t: Rec) => t._targetId === tab.targetId);
    if (!target) throw new Error("the page is not in its browser any more");
    const session: Rec = await target.createCDPSession();
    this.#session = session;
    this.#target = this.#main = tab.targetId;
    this.#attached = Date.now();
    this.#acks = [];
    this.#flying = 0;
    this.#missed = false;
    this.#history = 0;
    this.#stuck = this.#late = false;
    const on = (event: string, what: (e: any) => void) => session.on(event, (e: any) => { if (this.#session === session) what(e); });
    on("Page.screencastFrame", e => {
      this.#acks.push(e.sessionId);
      this.#sentAt = Date.now();
      this.#missed ||= ++this.#flying >= 3;
      const { deviceWidth: width, deviceHeight: height } = e.metadata ?? {};
      if (width > 0 && height > 0) this.update({ width, height });
      if (!this.picture(e.data)) this.taken();
    });
    on("Page.javascriptDialogOpening", e => {
      clearTimeout(this.#opening);
      const dialog = { kind: text(e.type, 40) || "alert", message: text(e.message), default: text(e.defaultPrompt) };
      this.#late = false;
      // omp accepts alerts at once: only one that stays is a question.
      this.#opening = setTimeout(() => this.asks(dialog), 150);
    });
    on("Page.javascriptDialogClosed", () => { clearTimeout(this.#opening); this.#stuck = false; this.asks(null); });
    on("Page.windowOpen", e => this.wantsWindow(text(e.url)));
    on("Page.frameNavigated", e => { if (!e.frame?.parentId) { this.#main = e.frame.id; this.#history = 0; } });
    on("Page.navigatedWithinDocument", e => { if (e.frameId === this.#main) this.#history = 0; });
    on("Page.frameStartedLoading", e => { if (e.frameId === this.#main) this.update({ loading: true }); });
    on("Page.frameStoppedLoading", e => { if (e.frameId === this.#main) { this.#history = 0; this.update({ loading: false }); } });
    const enabled = session.send("Page.enable");
    if (!await within(enabled, 1000)) {
      this.#stuck = true;
      const answered = () => {
        if (this.#session !== session) return;
        this.#stuck = false;
        if (this.#late) this.asks(null);
      };
      enabled.then(answered, answered);
    }
    await within(session.send("Page.startScreencast", { format: "jpeg", quality: QUALITY, everyNthFrame: 1 }), 1000);
    return session;
  }

  #drop() {
    const session = this.#session;
    this.#session = undefined;
    clearTimeout(this.#opening);
    if (!session) return;
    void session.send("Page.stopScreencast").catch(() => {}).then(() => session.detach()).catch(() => {});
  }

  /** Runs `code` as the agent's calls do; undefined when omp does not let it. */
  async #omp(code: string): Promise<any> {
    const session = this.host(), notice = this.tab.workerExitNotice;
    if (!session || typeof lib.runInTab !== "function") return undefined;
    try { return (await lib.runInTab(this.tab.name, { code, timeoutMs: 2000, session }))?.returnValue; }
    catch { return undefined; }
    finally { this.tab.workerExitNotice ??= notice; } // meant for the agent
  }

  /** Closes the list; `how` the user may have opened another. */
  #opened(how?: true | [number, number]) {
    this.#opener = how && { how, until: Date.now() + 600 };
    this.#native = false;
    this.lists(null);
  }

  /** What `fn` returns in the page, out of its own scripts' sight. */
  async #inPage(fn: string, ...args: unknown[]): Promise<any> {
    const { executionContextId: contextId } = await this.#call("Page.createIsolatedWorld", { frameId: this.#main, worldName: "ompdeck" });
    const expression = `(${fn})(${args.map(a => JSON.stringify(a)).join()})`;
    return (await this.#call("Runtime.evaluate", { expression, contextId, returnByValue: true }))?.result?.value;
  }

  /** A command on the page's session; one that is gone is attached anew at the next look. */
  async #call(method: string, params?: Rec): Promise<any> {
    const session = await this.#attach();
    try { return await session.send(method, params); }
    catch (e: any) {
      if (/closed|detached|crashed/i.test(String(e?.message))) { if (this.#session === session) this.#drop(); }
      throw e;
    }
  }

  protected async look() {
    this.quiet = QUIET_BUSY;
    await this.#attach();
    if (this.#stuck && !this.dialog) {
      const asked = await this.#omp("return await tab.dialog()");
      if (!this.#stuck || this.dialog) return;
      if (!asked?.open) throw new Error("the page does not answer");
      this.#late = true;
      this.asks({ kind: text(asked.type, 40) || "alert", message: text(asked.message), default: text(asked.defaultValue) });
    }
    // An open list is a window of its own to the engine: it is neither in the pictures nor does it get the pointer.
    if (this.dialog) this.#opened();
    const shown = this.list, opener = this.#opener;
    if (shown || opener) {
      this.quiet = PERIOD;
      const found = await within(this.#inPage(LIST, shown ? true : opener!.how).catch(() => null), 500);
      // The user's next input was quicker than the answer, or there was none.
      if (this.list !== shown || this.#opener !== opener || found === undefined) return;
      if (shown && (!found || this.#native && !found.native) || !shown && Date.now() >= opener!.until) this.#opened();
      else if (found) {
        this.#opener = undefined;
        this.#native ||= found.native;
        this.lists(found.list);
      }
    }
    if (Date.now() - this.#history >= 1000) {
      this.#history = Date.now();
      const log = await within(this.#call("Page.getNavigationHistory"), 1000);
      const now = log?.entries?.[log.currentIndex];
      if (now) this.update({ url: text(now.url), title: text(now.title, 300), back: log.currentIndex > 0, forward: log.currentIndex < log.entries.length - 1 });
    }
    // A page at rest may send no first picture on its own, and none of the last change after a dropped one.
    const before = this.shot, still = Date.now() - this.#sentAt > PERIOD && !this.#flying;
    if (!this.dialog && (before ? this.#missed && still : Date.now() - this.#attached > 300)) {
      this.#missed = false;
      const [shot, metrics] = await within(Promise.all([
        this.#call("Page.captureScreenshot", { format: "jpeg", quality: QUALITY }), this.#call("Page.getLayoutMetrics"),
      ]), 2000) ?? [];
      const view = metrics?.cssLayoutViewport;
      if (view && !this.page.width) this.update({ width: view.clientWidth, height: view.clientHeight });
      if (shot && this.shot === before) this.picture(shot.data);
    }
  }

  protected taken() {
    const session = this.#session, acks = this.#acks;
    this.#acks = [];
    if (session && acks.length) setTimeout(() => {
      if (this.#session === session) this.#flying -= acks.length;
      for (const sessionId of acks) session.send("Page.screencastFrameAck", { sessionId }).catch(() => {});
    }, PERIOD);
  }

  protected async end() { this.#drop(); }

  protected async send(steps: Step[]) {
    // Sent in order without waiting for each answer; the engine keeps the order.
    const sent: Promise<unknown>[] = [];
    const mask = (mods: Mod[] = []) => mods.reduce((sum, mod) => sum | MODS[mod], 0);
    for (const step of steps) {
      const list = this.list, native = this.#native;
      if (step.type === "mouse" && step.action === "down") {
        const again = list && step.x >= list.x && step.x < list.x + list.width && step.y >= list.y && step.y < list.y + list.height;
        this.#opened(again || step.button !== "left" ? undefined : [step.x, step.y]);
      } else if (step.type === "key" && list && ["Escape", "Enter", "Tab", " "].includes(step.key)) {
        this.#opened();
        // Only the list was meant, and the page knows of none.
        if (!native && step.key !== "Tab") continue;
      } else if (step.type === "key" && !list && opens(step.key, step.mods)) this.#opened(true);
      if (step.type === "text") { sent.push(this.#call("Input.insertText", { text: step.text })); continue; }
      const modifiers = mask(step.mods);
      if (step.type === "wheel") {
        sent.push(this.#call("Input.dispatchMouseEvent", { type: "mouseWheel", x: step.x, y: step.y, deltaX: step.dx, deltaY: step.dy, modifiers }));
      } else if (step.type === "mouse") {
        const button = step.button ?? "left";
        if (step.action === "down") this.#pressed |= BUTTONS[button];
        else if (step.action === "up") this.#pressed &= ~BUTTONS[button];
        const held = (Object.keys(BUTTONS) as Button[]).find(b => this.#pressed & BUTTONS[b]);
        sent.push(this.#call("Input.dispatchMouseEvent", {
          type: step.action === "move" ? "mouseMoved" : step.action === "down" ? "mousePressed" : "mouseReleased",
          x: step.x, y: step.y, modifiers, buttons: this.#pressed,
          button: step.action === "move" ? held ?? "none" : button, clickCount: step.action === "move" ? 0 : step.clicks ?? 1,
        }));
      } else {
        const typed = step.mods?.some(m => m !== "shift") ? undefined : step.text;
        const key = { key: step.key, code: step.code ?? "", windowsVirtualKeyCode: step.vk ?? 0, nativeVirtualKeyCode: step.vk ?? 0, modifiers };
        sent.push(this.#call("Input.dispatchKeyEvent", { ...key, type: typed ? "keyDown" : "rawKeyDown", ...(typed ? { text: typed, unmodifiedText: typed } : {}) }));
        sent.push(this.#call("Input.dispatchKeyEvent", { ...key, type: "keyUp" }));
      }
    }
    await Promise.all(sent);
  }
  protected async go(go: "back" | "forward" | "reload" | "stop") {
    if (go === "reload") return void await this.#call("Page.reload");
    if (go === "stop") return void await this.#call("Page.stopLoading");
    const log = await this.#call("Page.getNavigationHistory");
    const entry = log.entries[log.currentIndex + (go === "back" ? -1 : 1)];
    if (entry) await this.#call("Page.navigateToHistoryEntry", { entryId: entry.id });
  }
  protected async open(url: string) {
    const { errorText } = await this.#call("Page.navigate", { url });
    if (errorText) throw new Error(errorText);
  }
  protected async decide(accept: boolean, answer?: string) {
    if (this.#late) {
      if (await this.#omp(`await tab.handleDialog(${JSON.stringify({ accept, text: answer })}); return true`)) return;
      throw new Error("the agent is using the page");
    }
    await this.#call("Page.handleJavaScriptDialog", { accept, ...(answer === undefined ? {} : { promptText: answer }) });
  }
  protected async selection() { return await this.#inPage(SELECTION) ?? ""; }
  protected async pick(option: number) {
    const native = this.#native;
    this.#opened();
    if (native) await this.send([{ type: "key", key: "Escape", code: "Escape", vk: 27 }]);
    if (!await this.#inPage(PICK, option)) throw new Error("the list was closed");
  }
}

const views = new Map<Tab, View>();
/** Where a page was when its view ended, while omp says of it what it said then: omp learns of its own steps only. */
const left = new WeakMap<Tab, { info: Tab["info"]; page: View["page"] }>();
/** Address and title of a page nobody looks at. */
const known = (tab: Tab): { url?: string; title?: string } => {
  const last = left.get(tab);
  return last && last.info?.url === tab.info?.url && last.info?.title === tab.info?.title ? last.page : tab.info ?? {};
};

function view(tab: Tab, host: Host): View {
  let view = views.get(tab);
  if (view && !view.over) return view;
  view = tab.backend === "webkit" ? new WebKitView(tab) : new ChromiumView(tab, host);
  views.set(tab, view);
  const opened = view;
  void opened.run().finally(() => {
    if (views.get(tab) === opened) views.delete(tab);
    left.set(tab, { info: { ...tab.info }, page: opened.page });
  });
  return view;
}

/** The open pages, for the control snapshot. `agentOf` names the subagent behind a registry id. */
export function browserPages(agentOf: (id: string) => string | null): Rec[] {
  return tabs().slice(0, 50).map(tab => {
    const seen = views.get(tab)?.page ?? known(tab);
    return {
      name: text(tab.name, 200), id: idOf(tab), kind: text(tab.kindTag, 40), url: text(seen.url), title: text(seen.title, 300),
      agent: tab.ownerAgentId ? agentOf(tab.ownerAgentId) : null, live: live(tab),
    };
  });
}

const mods = (value: unknown) => value === undefined || Array.isArray(value) && value.every(m => Object.hasOwn(MODS, m));
const finite = (...values: unknown[]) => values.every(v => typeof v === "number" && Number.isFinite(v));
function valid(step: any): step is Step {
  switch (step?.type) {
    case "mouse": return ["move", "down", "up"].includes(step.action) && finite(step.x, step.y) && mods(step.mods)
      && (step.button === undefined || Object.hasOwn(BUTTONS, step.button)) && (step.clicks === undefined || finite(step.clicks));
    case "wheel": return finite(step.x, step.y, step.dx, step.dy) && mods(step.mods);
    case "key": return typeof step.key === "string" && !!step.key && mods(step.mods) && (step.text === undefined || typeof step.text === "string");
    case "text": return typeof step.text === "string" && step.text.length <= MAX_TEXT;
    default: return false;
  }
}

/** One `browser_*` command; throws what the user is told. */
export async function browserCommand(cmd: Rec, host: Host): Promise<Rec> {
  const tab = tabs().find(t => t.name === cmd.page && live(t));
  if (cmd.t === "browser_frame") {
    if (!tab) return { ok: true, value: { gone: true } };
    const wait = finite(cmd.wait) ? Math.min(Math.max(cmd.wait, 0), LINGER) : 0;
    // A page opened again under the name starts its counts anew.
    const same = cmd.id === idOf(tab);
    return { ok: true, value: await view(tab, host).frame(same ? cmd.after : 0, same ? cmd.shot : 0, wait) };
  }
  if (!tab || idOf(tab) !== cmd.id) throw new Error("the page was closed");
  const shown = view(tab, host);
  switch (cmd.t) {
    case "browser_input":
      if (!Array.isArray(cmd.steps) || cmd.steps.length > MAX_STEPS || !cmd.steps.every(valid)) throw new Error("bad input");
      await shown.input(cmd.steps);
      return { ok: true };
    case "browser_go":
      if (!["back", "forward", "reload", "stop"].includes(cmd.go)) throw new Error("bad navigation");
      await shown.navigate(cmd.go);
      return { ok: true };
    case "browser_open": {
      const url = URL.parse(String(cmd.url ?? ""));
      if (!url || !["http:", "https:", "file:", "about:"].includes(url.protocol)) throw new Error("not an address the page can open");
      await shown.visit(url.href);
      return { ok: true };
    }
    case "browser_answer":
      await shown.answer(cmd.accept === true, typeof cmd.text === "string" ? cmd.text : undefined);
      return { ok: true };
    case "browser_choose":
      if (!Number.isInteger(cmd.n)) throw new Error("bad choice");
      await shown.choose(cmd.n);
      return { ok: true };
    case "browser_copy":
      return { ok: true, value: await shown.copy(cmd.cut === true) };
    default: throw new Error("unknown cmd");
  }
}
