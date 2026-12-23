// The live gate's steps: the built app served by the real relay, paired with a real gateway
// that drives real omp on a scripted model (crates/deck-service/tests/pwa_live_stack.rs). One
// phone context runs every step in order (the pairing lives in its IndexedDB). Any console
// error, page error or CSP violation fails the run.

import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { BrowserContext, Locator, Page } from 'playwright-core';
import { persistentPhone } from '../../test/smoke/browser.ts';

/** What the launcher writes to `$OMPDECK_LIVE_URL_FILE`. */
export interface Stack {
  /** The desktop's pairing link (`<origin>/#pair=v1.…`). */
  link: string;
  /** `http://127.0.0.1:<relay port>`: the relay serving the app. */
  origin: string;
  /** `ws://127.0.0.1:<relay port>` */
  relay: string;
  /** The launcher's control endpoint. */
  control: string;
  /** The fixture project as the phone shows it. */
  project: string;
  /** Two-desktop runs: the key of a second relay room, for the second gateway (null otherwise). */
  second_room_key?: string | null;
}

interface Message {
  role: string;
  text: string;
}

interface ModelRequest {
  index: number;
  model: string;
  tools: boolean;
  last_user: string;
  images: string[];
  messages: Message[];
}

interface Requests {
  count: number;
  requests: ModelRequest[];
}

interface DeviceRow {
  name: string;
  platform: string;
  fingerprint: string;
  control: boolean;
  manage: boolean;
  online: boolean;
  push: boolean;
}

interface Pushed {
  path: string;
  payload?: {
    web_push?: number;
    notification?: { title?: string; body?: string; navigate?: string; tag?: string; actions?: { action: string; title: string }[] };
  };
  error?: string;
}

interface Subscription {
  endpoint: string;
  p256dh: string;
  auth: string;
}

const OUT = process.env['LIVE_OUT'] ?? '/tmp/pwa-smoke/live';
const STEP = 30_000;
/** omp's first start in a fresh sandbox (and a turn on the scripted model). */
const SLOW = 120_000;

export class LiveRun {
  readonly #stack: Stack;
  readonly errors: string[] = [];
  readonly csp: string[] = [];
  readonly sockets: { url: string; received: number; closed: boolean; error: string | null }[] = [];
  readonly report: string[] = [];
  readonly shots: string[] = [];
  #page: Page | null = null;

  constructor(stack: Stack) {
    this.#stack = stack;
  }

  get page(): Page {
    if (this.#page === null) throw new Error('no page');
    return this.#page;
  }

  note(step: string, observed: string): void {
    const line = `✓ ${step}: ${observed}`;
    this.report.push(line);
    console.log(line);
  }

  async shot(name: string): Promise<void> {
    const path = join(OUT, `${name}.png`);
    await this.page.screenshot({ path });
    this.shots.push(path);
  }

  async ctl<T>(path: string, init?: RequestInit): Promise<T> {
    const response = await fetch(`${this.#stack.control}${path}`, init);
    const body = await response.text();
    if (!response.ok) throw new Error(`control ${path}: ${response.status} ${body}`);
    return JSON.parse(body) as T;
  }

  async requests(after: number): Promise<Requests> {
    return this.ctl<Requests>(`/requests?after=${after}`);
  }

  /** Polls the model's requests (from `after` on) until one satisfies `f`. */
  async modelRequest(after: number, what: string, f: (request: ModelRequest) => boolean, timeout = SLOW): Promise<ModelRequest> {
    const end = Date.now() + timeout;
    for (;;) {
      const found = (await this.requests(after)).requests.find(f);
      if (found !== undefined) return found;
      if (Date.now() > end) throw new Error(`the model never received ${what}`);
      await Bun.sleep(200);
    }
  }

  /** Waits until the desktop's Mobile access view shows the device's push state as `want`. */
  async devicePush(fingerprint: string, want: boolean): Promise<void> {
    let last = '';
    for (const end = Date.now() + STEP; Date.now() < end; await Bun.sleep(200)) {
      const mobile = await this.ctl<{ devices: DeviceRow[] }>('/mobile');
      if (mobile.devices.some((entry) => entry.fingerprint === fingerprint && entry.push === want)) return;
      last = JSON.stringify(mobile.devices);
    }
    throw new Error(`the desktop never showed push ${want ? 'on' : 'off'} for ${fingerprint}: ${last}`);
  }

  async open(context: BrowserContext): Promise<void> {
    await this.attach(await context.newPage());
  }

  /** Watches `page` (console and page errors, WebSockets, CSP violations) and makes it current. */
  async attach(page: Page): Promise<void> {
    this.#page = page;
    page.on('pageerror', (error) => this.errors.push(`pageerror: ${error.message}`));
    page.on('console', (message) => {
      if (message.type() === 'error') this.errors.push(`console: ${message.text()}`);
    });
    page.on('websocket', (socket) => {
      const entry = { url: socket.url(), received: 0, closed: false, error: null as string | null };
      this.sockets.push(entry);
      socket.on('framereceived', () => {
        entry.received += 1;
      });
      socket.on('socketerror', (error) => {
        entry.error = error;
      });
      socket.on('close', () => {
        entry.closed = true;
      });
    });
    await page.exposeFunction('__liveCspViolation', (violation: string) => {
      this.csp.push(violation);
    });
    await page.addInitScript(() => {
      document.addEventListener('securitypolicyviolation', (event) => {
        const report: unknown = Reflect.get(window, '__liveCspViolation');
        if (typeof report === 'function') void report(`${event.violatedDirective} blocked ${event.blockedURI} (${event.sourceFile}:${event.lineNumber})`);
      });
    });
  }

  /** The composer's text field, once omp takes a prompt. */
  composer(): Locator {
    return this.page.locator('.composer');
  }

  /** Sends `text` and waits until the composer took it (cleared); otherwise fails with what the app showed. */
  async send(text: string): Promise<void> {
    const field = this.page.getByLabel('Message');
    await field.fill(text);
    await this.page.locator('.composer button.send').click({ timeout: SLOW });
    for (const end = Date.now() + SLOW; (await field.inputValue()) !== ''; await Bun.sleep(200)) {
      const toasts = await this.page.locator('.toast').allInnerTexts();
      if (toasts.some((toast) => /did not|failed|refused|not allowed|cannot/i.test(toast)) || Date.now() > end) {
        const live = await this.ctl<unknown>('/live').catch((error: unknown) => String(error));
        const model = await this.requests(0).catch(() => null);
        throw new Error(
          `sending “${text}” did not go through; toasts: ${JSON.stringify(toasts)}; gateway: ${JSON.stringify(live)}; model requests: ${model?.count ?? '?'}`,
        );
      }
    }
  }

  /** Waits for a transcript text matching `pattern`; returns it. */
  async transcript(pattern: RegExp, timeout = SLOW): Promise<string> {
    const found = this.page.getByText(pattern).first();
    await found.waitFor({ timeout });
    return (await found.innerText()).trim();
  }

  async idle(): Promise<void> {
    await this.page.locator('.composer.mode-send').waitFor({ timeout: SLOW });
  }

  /** Pretends the page went to the background (headless Chromium keeps it visible). */
  async setHidden(hidden: boolean): Promise<void> {
    await this.page.evaluate((hide) => {
      if (hide) {
        Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' });
        Object.defineProperty(document, 'hidden', { configurable: true, get: () => true });
      } else {
        Reflect.deleteProperty(document, 'visibilityState');
        Reflect.deleteProperty(document, 'hidden');
      }
      document.dispatchEvent(new Event('visibilitychange'));
    }, hidden);
  }
}

export function assert(condition: boolean, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

async function vapidPublicKey(): Promise<string> {
  const pair = await crypto.subtle.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify']);
  const raw = new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey));
  return Buffer.from(raw).toString('base64url');
}

/** Tries a real `pushManager.subscribe` (the browser's own push service). */
async function probeRealPush(page: Page): Promise<{ ok: true; endpoint: string } | { ok: false; error: string }> {
  const key = await vapidPublicKey();
  return page.evaluate(async (applicationServerKey) => {
    const registration = await navigator.serviceWorker.ready;
    const attempt = registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey }).then(
      async (subscription) => {
        const endpoint = subscription.endpoint;
        await subscription.unsubscribe();
        return { ok: true as const, endpoint };
      },
      (error: unknown) => ({ ok: false as const, error: error instanceof Error ? `${error.name}: ${error.message}` : String(error) }),
    );
    const { promise: timeout, resolve } = Promise.withResolvers<{ ok: false; error: string }>();
    setTimeout(() => resolve({ ok: false, error: 'no answer within 20 s' }), 20_000);
    return Promise.race([attempt, timeout]);
  }, key);
}

/** Replaces `PushManager` with one handing out `subscription` (the launcher's loopback receiver). */
async function stubPush(page: Page, subscription: Subscription): Promise<void> {
  await page.evaluate((sub) => {
    const bytes = (text: string): ArrayBuffer => {
      const b64 = text.replace(/-/g, '+').replace(/_/g, '/');
      const binary = atob(b64 + '='.repeat((4 - (b64.length % 4)) % 4));
      return Uint8Array.from(binary, (c) => c.charCodeAt(0)).buffer;
    };
    const keyBuffer = (key: BufferSource | string | null | undefined): ArrayBuffer | null => {
      if (key === null || key === undefined) return null;
      if (typeof key === 'string') return bytes(key);
      if (key instanceof ArrayBuffer) return key;
      const view = new Uint8Array(key.buffer, key.byteOffset, key.byteLength);
      return view.slice().buffer;
    };
    let current: PushSubscription | null = null;
    const make = (key: ArrayBuffer | null): PushSubscription =>
      ({
        endpoint: sub.endpoint,
        expirationTime: null,
        options: { userVisibleOnly: true, applicationServerKey: key },
        getKey: (name: PushEncryptionKeyName) => bytes(name === 'p256dh' ? sub.p256dh : sub.auth),
        unsubscribe: async () => {
          current = null;
          return true;
        },
        toJSON: () => ({ endpoint: sub.endpoint, expirationTime: null, keys: { p256dh: sub.p256dh, auth: sub.auth } }),
      }) as unknown as PushSubscription;
    PushManager.prototype.subscribe = async function (options?: PushSubscriptionOptionsInit): Promise<PushSubscription> {
      current = make(keyBuffer(options?.applicationServerKey));
      return current;
    };
    PushManager.prototype.getSubscription = async function (): Promise<PushSubscription | null> {
      return current;
    };
  }, subscription);
}

/** The parts of the push worker's global scope the spec uses (its types and the page's exclude each other). */
interface WorkerScope {
  registration: {
    scope: string;
    getNotifications(): Promise<ShownNotification[]>;
    showNotification?: (title: string, options?: NotificationOptions) => Promise<void>;
  };
  /** Set by `deliver`: settles once the worker has shown the push. */
  pushShown?: Promise<void>;
  dispatchEvent(event: Event): boolean;
  NotificationEvent: new (type: string, init: { notification: ShownNotification; action: string }) => Event;
}

type ShownNotification = Notification & { actions?: { action: string; title: string }[] };

/** The worker that shows this desktop's pushes (scope `/d/<id>/`), and how to hand it one. */
interface PushWorker {
  /** Delivers `payload` as the browser's push service would; returns once the worker has shown it. */
  deliver(payload: unknown): Promise<void>;
  /** What it shows now. */
  shown(): Promise<{ body: string; actions: string[] }[]>;
  /** Presses the button `title` of the one notification shown; returns once the worker is done with it. */
  press(title: string): Promise<void>;
}

async function pushWorker(context: BrowserContext, page: Page, origin: string): Promise<PushWorker> {
  const cdp = await context.newCDPSession(page);
  const registrations = new Map<string, string>();
  cdp.on('ServiceWorker.workerRegistrationUpdated', (event) => {
    for (const { scopeURL, registrationId, isDeleted } of event.registrations) {
      if (isDeleted) registrations.delete(scopeURL);
      else registrations.set(scopeURL, registrationId);
    }
  });
  await cdp.send('ServiceWorker.enable');
  let scope: string | undefined;
  for (const end = Date.now() + STEP; scope === undefined; await Bun.sleep(50)) {
    scope = [...registrations.keys()].find((url) => new URL(url).pathname.startsWith('/d/'));
    assert(Date.now() < end, `no push registration: ${[...registrations.keys()].join(', ')}`);
  }
  const at = scope;
  const worker = async () => {
    await cdp.send('ServiceWorker.startWorker', { scopeURL: at });
    for (const end = Date.now() + STEP; ; await Bun.sleep(50)) {
      for (const candidate of context.serviceWorkers()) {
        const own = await candidate.evaluate(() => (self as unknown as WorkerScope).registration.scope).catch(() => null);
        if (own === at) return candidate;
      }
      assert(Date.now() < end, 'the push worker did not start');
    }
  };
  return {
    // Chromium drops a notification for good when `getNotifications` runs while it is being shown, so
    // nothing may ask before the worker is done showing it.
    deliver: async (payload) => {
      const own = await worker();
      await own.evaluate(() => {
        const scope = self as unknown as WorkerScope;
        const { registration } = scope;
        scope.pushShown = new Promise((resolve, reject) => {
          registration.showNotification = (title, options) => {
            delete registration.showNotification;
            const shown = registration.showNotification!(title, options);
            shown.then(resolve, reject);
            return shown;
          };
        });
      });
      await cdp.send('ServiceWorker.deliverPushMessage', { origin, registrationId: registrations.get(at) ?? '', data: JSON.stringify(payload) });
      await own.evaluate(() => (self as unknown as WorkerScope).pushShown);
    },
    shown: async () =>
      (await worker()).evaluate(async () => {
        const notifications = await (self as unknown as WorkerScope).registration.getNotifications();
        return notifications.map((n) => ({ body: n.body, actions: (n.actions ?? []).map((action) => action.title) }));
      }),
    // Nothing presses a notification in headless Chromium, so the worker's own handler gets the click
    // (a scripted event cannot carry `waitUntil`; this one hands it over).
    press: async (title) =>
      (await worker()).evaluate(async (wanted) => {
        const scope = self as unknown as WorkerScope;
        const [notification] = await scope.registration.getNotifications();
        const action = notification?.actions?.find((a) => a.title === wanted);
        if (notification === undefined || action === undefined) throw new Error(`no button ${wanted}`);
        const event = new scope.NotificationEvent('notificationclick', { notification, action: action.action });
        const jobs: Promise<unknown>[] = [];
        Object.defineProperty(event, 'waitUntil', { value: (job: Promise<unknown>) => jobs.push(job) });
        scope.dispatchEvent(event);
        await Promise.all(jobs);
      }, title),
  };
}

/** Questions of a real session answered from their notifications, with the app open in the background. */
async function answerFromNotifications(live: LiveRun, stack: Stack, context: BrowserContext): Promise<void> {
  const worker = await pushWorker(context, live.page, stack.origin);
  const until = async <T>(what: string, f: () => Promise<T | undefined>): Promise<T> => {
    for (const end = Date.now() + SLOW; ; await Bun.sleep(100)) {
      const value = await f();
      if (value !== undefined) return value;
      assert(Date.now() < end, `timed out: ${what}`);
    }
  };
  /** Sends `prompt` and returns the notification its approval becomes on the phone. */
  const ask = async (prompt: string, command: string) => {
    const before = (await live.ctl<Pushed[]>('/pushes')).length;
    await live.send(prompt);
    const payload = await until(`the push for ${prompt}`, async () => {
      const pushes = (await live.ctl<Pushed[]>('/pushes')).slice(before);
      return pushes.find((push) => push.payload?.notification?.body?.includes(command) === true)?.payload;
    });
    await worker.deliver(payload);
    const shown = await until('the notification', async () => (await worker.shown())[0]);
    assert(shown.body.includes(`echo ${command}`), `the notification: ${JSON.stringify(shown)}`);
    assert(JSON.stringify(shown.actions) === JSON.stringify(['Allow', 'Deny']), `its buttons: ${JSON.stringify(shown.actions)}`);
    return shown;
  };
  const result = async (after: number, marker: string) => {
    const request = await live.modelRequest(after, `the result of ${marker}`, (r) => r.last_user.includes(marker) && r.messages.at(-1)?.role === 'tool');
    return request.messages.at(-1)?.text ?? '';
  };
  const card = live.page.locator('.ui-card');

  await live.setHidden(true);
  const sockets = live.sockets.length;
  const own = live.sockets.filter((socket) => !socket.closed);
  let seen = (await live.requests(0)).count;
  const asked = await ask('DENY-RUN-MARK', 'deny-run');
  await worker.press('Deny');
  const denied = await result(seen, 'DENY-RUN-MARK');
  assert(/denied/i.test(denied) && !denied.split('\n').includes('deny-run'), `the denied result: ${denied}`);
  assert((await worker.shown()).length === 0, 'an answer that arrived says nothing more');
  await card.waitFor({ state: 'detached' });
  await live.idle();

  seen = (await live.requests(0)).count;
  await ask('ALLOW-RUN-MARK', 'allow-run');
  await worker.press('Allow');
  const allowed = await result(seen, 'ALLOW-RUN-MARK');
  assert(allowed.includes('allow-run') && !/denied/i.test(allowed), `the allowed result: ${allowed}`);
  assert((await worker.shown()).length === 0, 'an answer that arrived says nothing more');
  await card.waitFor({ state: 'detached' });
  await live.idle();

  // Answered in the app first: the button says so and changes nothing.
  seen = (await live.requests(0)).count;
  await ask('LATE-RUN-MARK', 'late-run');
  await card.getByRole('button', { name: /Deny/ }).click();
  assert(/denied/i.test(await result(seen, 'LATE-RUN-MARK')), 'the app denied it');
  await worker.press('Allow');
  const [late] = await worker.shown();
  assert(late?.body.startsWith('Already answered.') === true && late.actions.length === 0, `a late answer: ${JSON.stringify(late)}`);
  await live.idle();
  await live.setHidden(false);
  assert(own.length === 1 && own.every((socket) => !socket.closed) && live.sockets.length === sockets, `the app's own connection was replaced: ${JSON.stringify(live.sockets)}`);
  live.note(
    'push (answers)',
    `“${asked.body.replaceAll('\n', ' ')}” → Deny reached real omp (“${denied.split('\n')[0]?.slice(0, 80)}”), Allow ran the command, an answered question says so; the app's own connection stayed`,
  );
}

async function notificationsScreen(page: Page): Promise<void> {
  await page.getByRole('navigation', { name: 'Main' }).getByRole('button', { name: /Settings/ }).click();
  await page.locator('button.hub-row', { hasText: 'Notifications' }).click();
  await page.getByRole('switch', { name: 'Push notifications' }).waitFor();
}

async function setPush(page: Page, on: boolean): Promise<void> {
  const toggle = page.getByRole('switch', { name: 'Push notifications' });
  await toggle.click();
  await page.locator(`.switch[aria-checked="${on}"]`).first().waitFor({ timeout: STEP });
  await page.getByText(on ? 'subscribed' : 'not subscribed', { exact: true }).waitFor({ timeout: STEP });
}

interface LiveTreeRoute {
  kind: string;
  session?: string | null;
  liveKey?: string | null;
}

interface LiveTreeController {
  session_path: string | null;
  live_control: boolean;
}

async function runTree(live: LiveRun, page: Page): Promise<void> {
  const a = 'TREE-A first turn';
  const b = 'TREE-B abandoned turn';
  const c = 'TREE-C replacement turn';
  const reply = (prompt: string) => `LIVE-REPLY to: ${prompt}`;
  const chat = page.locator('.chat-content');
  const composer = page.getByRole('textbox', { name: 'Message', exact: true });
  const toast = page.locator('.toasts');
  const back = page.getByRole('button', { name: 'Back', exact: true });
  const tree = page.locator('.tree-screen');
  const dialog = page.getByRole('dialog');
  const routes = () => page.evaluate(() => history.state.stack as LiveTreeRoute[]);
  const turn = async (prompt: string) => {
    await live.send(prompt);
    await chat.getByText(reply(prompt), { exact: true }).waitFor({ timeout: SLOW });
    await live.idle();
  };
  const openTree = async () => {
    await page.getByRole('button', { name: 'Session actions', exact: true }).click();
    await dialog.getByRole('button', { name: /Session tree/ }).click();
    await tree.getByRole('list', { name: 'Session entries' }).waitFor();
  };
  const choose = async (kind: 'You' | 'Assistant', text: string) => {
    await tree.getByRole('button', { name: `${kind}: ${text}`, exact: true }).click();
  };
  const go = async (kind: 'You' | 'Assistant', text: string, notice: string) => {
    await choose(kind, text);
    await dialog.getByRole('button', { name: /Go here/ }).click();
    await toast.getByText(notice, { exact: true }).waitFor();
    await composer.waitFor();
  };
  const checkBranch = async (...prompts: string[]) => {
    for (const prompt of prompts) {
      await chat.getByText(prompt, { exact: true }).waitFor({ state: 'detached' });
      await chat.getByText(reply(prompt), { exact: true }).waitFor({ state: 'detached' });
    }
    await chat.getByText(a, { exact: true }).waitFor();
    await chat.getByText(reply(a), { exact: true }).waitFor();
  };

  await turn(a);
  await turn(b);
  const origin = (await routes()).at(-1);
  assert(origin?.kind === 'conversation' && origin.liveKey != null, `missing original live route: ${JSON.stringify(origin)}`);
  const originalTitle = await page.locator('.chat .top h2').innerText();
  await openTree();
  const original = (await routes()).at(-1)?.session;
  assert(original != null, 'tree route is missing the original session id');
  const here = tree.locator('#tree-here');
  await here.getByText(/you are here/).waitFor();
  const visible = await here.evaluate((row) => {
    const body = row.closest('.body')?.getBoundingClientRect();
    const rect = row.getBoundingClientRect();
    return body !== undefined && rect.top >= Math.max(body.top, 0) && rect.bottom <= Math.min(body.bottom, window.innerHeight);
  });
  assert(visible, 'the here row is outside the scroll viewport when the tree opens');
  const listed = await tree.getByRole('list', { name: 'Session entries' }).getByRole('listitem').count();
  const total = Number(await tree.locator('.top .count').innerText());
  assert(total === listed && total >= 4, `tree total ${total}, listed ${listed}`);
  assert(await tree.getByRole('button', { name: /Load (earlier|more) entries/ }).count() === 0, 'the tiny tree is unexpectedly paged');
  await live.shot('tree-01-here');
  live.note('tree opens at the leaf', `the here row was fully in view without scrolling; the count and the complete list both have ${listed} entries`);

  await go('Assistant', reply(a), 'Moved there — new prompts continue from this point');
  const returned = await routes();
  assert(returned.length === 1 && returned[0]?.kind === 'conversation' && returned[0]?.liveKey === origin.liveKey, `jump did not return to the original live conversation: ${JSON.stringify(returned)}`);
  await checkBranch(b);
  await live.shot('tree-02-jump');
  const seen = (await live.requests(0)).count;
  await turn(c);
  const replacement = await live.modelRequest(seen, 'replacement turn C', (request) => request.tools && request.last_user.includes(c));
  assert(replacement.messages.some(({ role, text }) => role === 'user' && text.includes(a)), 'turn C did not include turn A');
  assert(!replacement.messages.some(({ text }) => text.includes(b)), `turn C included the abandoned turn B: ${JSON.stringify(replacement.messages)}`);
  const chatText = await chat.innerText();
  const replyA = chatText.indexOf(reply(a));
  assert(replyA >= 0 && chatText.indexOf(reply(c)) > replyA, 'reply C does not follow reply A');
  await live.shot('tree-03-replacement');
  live.note('tree jump to reply A', 'the only conversation route stayed live, B and its reply disappeared, and the model received C with A but not B');

  const editNotice = 'Moved before that prompt — its text is in the composer';
  await openTree();
  await go('You', b, editNotice);
  const restored = await composer.inputValue();
  assert(restored === b, `the composer did not recover B exactly: ${JSON.stringify(restored)}`);
  await checkBranch(b, c);
  await live.shot('tree-04-restored-prompt');

  const draft = 'Unsent draft typed on the phone';
  await composer.fill(draft);
  await openTree();
  await go('You', a, editNotice);
  const merged = await composer.inputValue();
  assert(merged === `${a}\n\n${draft}`, `the existing phone draft was not preserved after the recovered prompt: ${JSON.stringify(merged)}`);
  await chat.getByText(reply(a), { exact: true }).waitFor({ state: 'detached' });
  await live.shot('tree-05-kept-draft');
  live.note('tree jumps to prompts', 'jumping to B restored its exact text and showed only its parent branch (A and reply A); jumping to A kept the phone draft after a blank line');

  const expectFork = async (prompt: string, ...otherSessions: string[]) => {
    await live.idle();
    await composer.waitFor();
    assert(await composer.isEnabled(), 'the fork composer is disabled');
    assert(await page.getByRole('button', { name: 'Resume', exact: true }).count() === 0, 'the fork requires manual Resume');
    const opened = (await routes()).at(-1);
    assert(opened?.kind === 'conversation' && opened.session != null && opened.liveKey != null && opened.liveKey !== origin.liveKey, `fork did not open a new live conversation: ${JSON.stringify(opened)}`);
    assert(!otherSessions.includes(opened.session), `the fork reused session ${opened.session}`);
    await turn(prompt);
    const active = await live.ctl<LiveTreeController[]>('/live');
    for (const id of [...otherSessions, opened.session]) {
      assert(active.some((entry) => entry.live_control && entry.session_path?.endsWith(`_${id}.jsonl`)), `session ${id} is not live: ${JSON.stringify(active)}`);
    }
    return opened.session;
  };

  await openTree();
  await choose('Assistant', reply(a));
  await dialog.getByRole('button', { name: /Fork here/ }).click();
  // The tree is a separate screen, so the fork's composer cannot be mistaken for the original.
  const entryFork = await expectFork('TREE-FORK-ENTRY live reply', original);
  await live.shot('tree-06-entry-fork');
  live.note('fork here', `new session ${entryFork} accepted and answered a prompt without Resume; original ${original} remains live`);

  await back.click();
  await tree.getByRole('list', { name: 'Session entries' }).waitFor();
  await back.click();
  await composer.waitFor();
  await page.getByRole('button', { name: 'Session actions', exact: true }).click();
  await dialog.getByRole('button', { name: /Fork session/ }).click();
  await dialog.getByRole('button', { name: 'Fork', exact: true }).click();
  await dialog.waitFor({ state: 'detached' });
  const wholeFork = await expectFork('TREE-FORK-WHOLE live reply', original, entryFork);
  await live.shot('tree-07-conversation-fork');

  await back.click();
  await composer.waitFor();
  await back.click();
  const running = page.getByRole('region', { name: 'Running sessions', exact: true });
  const originalCard = running.getByText(originalTitle, { exact: true });
  const nextCard = running.getByRole('button', { name: 'Next running session' });
  const previousCard = running.getByRole('button', { name: 'Previous running session' });
  await running.locator('.focus-open').waitFor();
  while (await previousCard.isVisible() && await previousCard.isEnabled()) await previousCard.click();
  while (!await originalCard.isVisible() && await nextCard.isVisible() && await nextCard.isEnabled()) await nextCard.click();
  await originalCard.waitFor();
  await live.shot('tree-08-original-listed');
  live.note('fork session', `new session ${wholeFork} accepted and answered a prompt without Resume; both forks and original remain live, and the original is in Running sessions`);
}

async function reportTreeFailure(live: LiveRun): Promise<void> {
  const page = live.page;
  const dom = await page.evaluate(() => ({
    route: history.state?.stack,
    header: document.querySelector('.screen .top')?.textContent,
    dialog: document.querySelector('.sheet')?.textContent,
    notices: document.querySelector('.toasts')?.textContent,
    tree: Array.from(document.querySelectorAll('.tree-row'), (row) => row.textContent),
    transcript: document.querySelector('.chat-content')?.textContent?.slice(-4000),
    composer: document.querySelector<HTMLTextAreaElement>('.compose-text')?.value,
    buttons: Array.from(document.querySelectorAll<HTMLButtonElement>('.sheet button, .composer button'), (button) => ({
      text: button.textContent?.trim(), disabled: button.disabled,
    })),
  })).catch((error: unknown) => String(error));
  const controllers = await live.ctl<unknown>('/live').catch((error: unknown) => String(error));
  console.error(`live --tree: failure screenshot ${join(OUT, 'tree-failure.png')}\nDOM: ${JSON.stringify(dom)}\n/live: ${JSON.stringify(controllers)}`);
}

export async function runLive(stack: Stack): Promise<LiveRun> {
  mkdirSync(OUT, { recursive: true });
  const live = new LiveRun(stack);
  const profile = mkdtempSync(join(tmpdir(), 'pwa-live-profile-'));
  try {
    const context = await persistentPhone(profile);
    try {
      context.setDefaultTimeout(STEP);
      if (!process.argv.includes('--tree')) await context.grantPermissions(['notifications'], { origin: stack.origin });
      await live.open(context);
      await steps(live, stack, live.page);
    } catch (error) {
      const treeOnly = process.argv.includes('--tree');
      await live.shot(treeOnly ? 'tree-failure' : 'failure').catch(() => undefined);
      if (treeOnly) await reportTreeFailure(live).catch((failure: unknown) => console.error(`Failed to capture tree diagnostics: ${String(failure)}`));
      throw error;
    } finally {
      await context.close();
    }
  } finally {
    rmSync(profile, { recursive: true, force: true });
  }
  return live;
}

async function steps(live: LiveRun, stack: Stack, page: Page): Promise<void> {
  const modelsOnly = process.argv.includes('--models');
  const treeOnly = process.argv.includes('--tree');
  // -- pair --
  await page.goto(stack.link);
  await page.getByRole('button', { name: 'Pair this phone' }).waitFor();
  const href = page.url();
  assert(!href.includes('#pair='), `#pair= still in location.href: ${href}`);
  await live.shot('01-pair-invite');
  await page.getByRole('button', { name: 'Pair this phone' }).click();
  await page.getByText('Approve on your desktop').waitFor();
  const phoneFingerprint = (await page.locator('.fingerprint').innerText()).trim();
  let desktopFingerprint: string | null = null;
  for (const end = Date.now() + STEP; desktopFingerprint === null; ) {
    desktopFingerprint = (await live.ctl<{ fingerprint: string | null }>('/pairing')).fingerprint;
    if (desktopFingerprint === null) {
      assert(Date.now() < end, 'the desktop never showed an approval request');
      await Bun.sleep(100);
    }
  }
  await live.shot('02-pair-fingerprint');
  assert(phoneFingerprint === desktopFingerprint, `fingerprints differ: phone ${phoneFingerprint}, desktop ${desktopFingerprint}`);
  await live.ctl('/approve', { method: 'POST', body: phoneFingerprint });
  await page.getByText(/Connected/).first().waitFor({ timeout: STEP });
  assert(!page.url().includes('#pair='), `#pair= back in location.href: ${page.url()}`);
  const mobile = await live.ctl<{ devices: DeviceRow[] }>('/mobile');
  const device = mobile.devices.find((entry) => entry.fingerprint === phoneFingerprint);
  assert(device !== undefined, `the desktop lists no device ${phoneFingerprint}: ${JSON.stringify(mobile)}`);
  assert(device.control && device.manage, `permissions ${JSON.stringify(device)}`);
  live.note('pair', `fingerprint ${phoneFingerprint} matched the desktop's approval dialog; approved View+Control+Manage as “${device.name}”; location ${page.url()}`);

  // -- the relay's WebSocket under its CSP --
  const deviceSocket = live.sockets.find((socket) => socket.url.startsWith(`${stack.relay}/v1/device`) && socket.received > 0 && !socket.closed);
  assert(deviceSocket !== undefined, `no open device WebSocket with traffic: ${JSON.stringify(live.sockets)}`);
  live.note('websocket', `${deviceSocket.url} open under the relay's CSP, ${deviceSocket.received} frames received so far`);

  // -- sessions --
  const projectRow = page.locator('button.name', { hasText: stack.project }).first();
  await projectRow.waitFor({ timeout: STEP });
  if ((await projectRow.getAttribute('aria-expanded')) !== 'true') await projectRow.click();
  await page.getByText('Seeded', { exact: true }).first().waitFor();
  await live.shot('03-sessions');
  live.note('sessions', `project ${stack.project} listed with its seeded session “Seeded”`);

  if (!modelsOnly && !treeOnly) {
    // -- push: enable (real push service first, then the stubbed one) --
    await notificationsScreen(page);
    const probe = await probeRealPush(page);
    if (probe.ok) {
      // The real push service answered: the desktop must accept its endpoint (SSRF guard).
      await setPush(page, true);
      await live.devicePush(phoneFingerprint, true);
      live.note('push (real)', `pushManager.subscribe → ${new URL(probe.endpoint).host}; the desktop accepted it`);
      await setPush(page, false);
    } else {
      live.note('push (real)', `headless Chromium cannot subscribe to the real push service (${probe.error}); stubbing PushManager`);
    }
    const subscription = await live.ctl<Subscription>('/push-subscription');
    await stubPush(page, subscription);
    await setPush(page, true);
    await live.devicePush(phoneFingerprint, true);
    await live.shot('04-push-on');
    live.note('push (subscribe)', `stubbed subscription to ${subscription.endpoint} sent; the desktop reports the device subscribed`);
    // Off until asked for: a question's text shows on the lock screen.
    const answers = page.getByRole('switch', { name: 'Show questions and answer them' });
    assert((await answers.getAttribute('aria-checked')) === 'false', 'answers in notifications start off');
    await answers.click();
    await page.locator('.switch[aria-label="Show questions and answer them"][aria-checked="true"]').waitFor({ timeout: STEP });
    await live.shot('04-push-answers');

    await page.getByRole('button', { name: 'Back', exact: true }).click();
    await page.getByRole('navigation', { name: 'Main' }).getByRole('button', { name: /Sessions/ }).click();
  }
  // -- prompt: a new session in the fixture project --
  await page.getByRole('button', { name: `New session in ${stack.project}` }).click();
  // While omp starts the composer offers Insert only; Send appears once omp is idle.
  const sawStarting = await page
    .getByText('omp is starting…')
    .waitFor({ timeout: 10_000 })
    .then(
      () => true,
      () => false,
    );
  if (sawStarting) await live.shot('05a-starting');
  await live.idle();
  const modelCard = page.getByRole('button', { name: 'Model and effort' });
  await modelCard.filter({ hasText: 'fake-1' }).waitFor({ timeout: STEP });
  assert((await live.requests(0)).count === 0, 'the initial model must be known before the first prompt');
  live.note('initial model', 'fake-1 shown before any model request, without a desktop view');
  if (treeOnly) {
    await runTree(live, page);
    assert(live.errors.length === 0, `console/page errors: ${live.errors.join(' | ')}`);
    assert(live.csp.length === 0, `CSP violations: ${live.csp.join(' | ')}`);
    live.note('tree browser diagnostics', '0 console/page errors; 0 CSP violations');
    return;
  }

  const switchModel = async (name: string, id: string): Promise<void> => {
    await modelCard.click();
    await page.locator('.option-list[aria-busy="false"]').waitFor();
    await page.locator('[role="group"][aria-label="fake"] button.option', { hasText: name }).click();
    await page.locator('.sheet').waitFor({ state: 'detached' });
    await modelCard.filter({ hasText: id }).waitFor({ timeout: STEP });
  };
  await switchModel('Fake Two', 'fake-2');
  live.note('mobile-only switch', 'model card updated to fake-2 before the first prompt');

  // -- picker: provider dropdown, groups, order, shared favorites --
  interface Prefs {
    favorites: string[];
    provider: string | null;
  }
  const prefs = (): Promise<Prefs> => live.ctl<Prefs>('/model-preferences');
  const setPrefs = (next: Prefs): Promise<Prefs> => live.ctl<Prefs>('/model-preferences', { method: 'POST', body: JSON.stringify(next) });
  const sheet = page.getByRole('dialog');
  const names = (scope: string): Promise<string[]> =>
    sheet.locator(`${scope} button.option`).evaluateAll((rows) => rows.map((row) => (row.querySelector('.grow')?.firstChild?.textContent ?? '').trim()));
  const eventually = async (what: string, f: () => Promise<boolean>): Promise<void> => {
    const end = Date.now() + STEP;
    while (!(await f())) {
      assert(Date.now() < end, `timed out: ${what}`);
      await page.waitForTimeout(100);
    }
  };
  const openPicker = async (): Promise<void> => {
    await modelCard.click();
    await sheet.getByLabel('Provider').waitFor();
    await sheet.getByText('Loading models…').waitFor({ state: 'detached' });
    await sheet.locator('.option-list[aria-busy="false"]').waitFor();
  };
  const closePicker = async (): Promise<void> => {
    await page.keyboard.press('Escape');
    await sheet.waitFor({ state: 'detached' });
  };
  await setPrefs({ favorites: [], provider: null });
  const requestsBefore = (await live.requests(0)).count;
  await openPicker();
  const provider = sheet.getByLabel('Provider');
  assert(
    JSON.stringify(await provider.locator('option').allTextContents()) === JSON.stringify(['All providers (4)', 'fake (3)', 'other (1)']),
    'provider dropdown lists All providers and each provider with its count',
  );
  assert(JSON.stringify(await names('[role="group"][aria-label="fake"]')) === JSON.stringify(['Fake Ten', 'Fake Two', 'Fake One']), 'fake group is newest first');
  assert(JSON.stringify(await names('[role="group"][aria-label="other"]')) === JSON.stringify(['Other One']), 'other group');
  await live.shot('05a-model-picker');

  // Starring never switches the model or closes the sheet; favorites lead in starring order.
  await sheet.getByRole('button', { name: 'Star Other One', exact: true }).click();
  await sheet.getByRole('button', { name: 'Unstar Other One', exact: true }).first().waitFor({ timeout: STEP });
  await sheet.getByRole('button', { name: 'Star Fake One', exact: true }).click();
  await eventually('favorites in starring order', async () => JSON.stringify(await names('[role="group"][aria-label="Favorites"]')) === JSON.stringify(['Other One', 'Fake One']));
  assert(await sheet.isVisible(), 'starring keeps the sheet open');
  assert(JSON.stringify((await prefs()).favorites) === JSON.stringify(['other/other-1', 'fake/fake-1']), 'stars reached the shared desktop settings in order');
  assert((await live.requests(0)).count === requestsBefore, 'starring made no model request');
  await modelCard.filter({ hasText: 'fake-2' }).waitFor({ timeout: STEP });
  // A favorite no longer in the catalog stays visible, disabled, and can be unstarred.
  await closePicker();
  await setPrefs({ favorites: ['other/other-1', 'gone/missing-model', 'fake/fake-1'], provider: null });
  await openPicker();
  assert(
    JSON.stringify(await names('[role="group"][aria-label="Favorites"]')) === JSON.stringify(['Other One', 'gone/missing-model', 'Fake One']),
    'desktop-side favorites appear on reopen in order, the missing one included',
  );
  const missing = sheet.locator('[role="group"][aria-label="Favorites"] button.option', { hasText: 'Not available now' });
  assert(await missing.isDisabled(), 'an unavailable favorite cannot be selected');
  await sheet.getByRole('button', { name: 'Unstar gone/missing-model', exact: true }).click();
  await eventually('unavailable favorite removed', async () => (await prefs()).favorites.join(',') === 'other/other-1,fake/fake-1');
  // Provider filter: saved on the desktop, search ANDs words, unknown provider reads as All.
  await provider.selectOption('other');
  await eventually('provider saved', async () => (await prefs()).provider === 'other');
  await sheet.locator('[role="group"][aria-label="fake"]').waitFor({ state: 'detached' });
  await closePicker();
  await openPicker();
  assert((await provider.inputValue()) === 'other', 'the provider filter persists across reopening');
  await closePicker();
  await setPrefs({ favorites: ['other/other-1', 'fake/fake-1'], provider: 'vanished' });
  await openPicker();
  assert((await provider.inputValue()) === '', 'an unknown saved provider shows All providers');
  await sheet.getByPlaceholder('Filter models').fill('fake ten');
  await eventually('search narrows', async () => JSON.stringify(await names('[role="group"][aria-label="fake"]')) === JSON.stringify(['Fake Ten']));
  await sheet.getByPlaceholder('Filter models').fill('');
  await closePicker();
  await setPrefs({ favorites: [], provider: null });
  assert((await live.requests(0)).count === requestsBefore, 'no preference step made a model request');
  live.note('model picker', 'provider list/groups/newest-first order, stars (incl. unavailable), shared persistence and no accidental switch verified');
  await switchModel('Fake One', 'fake-1');
  await switchModel('Fake Two', 'fake-2');
  await live.ctl('/desktop-view', { method: 'POST', body: 'true' });
  await page.locator('.chat-details').getByRole('button', { name: 'Model and effort' }).waitFor();
  await switchModel('Fake One', 'fake-1');
  await switchModel('Fake Two', 'fake-2');
  await live.ctl('/desktop-view', { method: 'POST', body: 'true' });
  await modelCard.filter({ hasText: 'fake-2' }).waitFor({ timeout: STEP });
  await live.shot('05b-model-desktop-open');
  live.note('desktop-open switch', 'real controlling desktop frontend attached; phone model card followed both changes');
  live.note('new session', `${sawStarting ? 'composer showed “omp is starting…” (Insert only), then ' : ''}Send once omp was idle`);
  let seen = (await live.requests(0)).count;
  await live.send('PROMPT-MARK hello from the phone');
  const reply = await live.transcript(/LIVE-REPLY to: PROMPT-MARK hello from the phone/);
  await live.idle();
  await live.shot('05-prompt-reply');
  live.note('prompt', `transcript shows “${reply}”`);
  const switched = await live.modelRequest(seen, 'the selected model', (request) => request.tools && request.last_user.includes('PROMPT-MARK'));
  assert(switched.model === 'fake-2', `model selection did not apply: request used ${switched.model}`);
  live.note('model applied', `omp sent the prompt to ${switched.model}, not just a changed label`);
  await live.ctl('/desktop-view', { method: 'POST', body: 'false' });
  if (modelsOnly) {
    assert(live.csp.length === 0, `CSP violations: ${live.csp.join(' | ')}`);
    assert(live.errors.length === 0, `console/page errors: ${live.errors.join(' | ')}`);
    return;
  }

  // -- ask (omp 18.18: one HTML form, `<p>Pick a color?</p>` over radios red/blue named `color`) --
  seen = (await live.requests(0)).count;
  await live.send('ASK-MARK choose one');
  const card = page.locator('.ui-card.kind-form', { hasText: 'Pick a color?' });
  await card.waitFor({ timeout: SLOW });
  await live.shot('06-ask-card');
  await card.getByRole('radio', { name: 'blue' }).click();
  await card.getByRole('button', { name: /Submit/ }).click();
  await card.waitFor({ state: 'detached' });
  const asked = await live.modelRequest(seen, 'the ask result', (request) => request.last_user.includes('ASK-MARK') && request.messages.some((m) => m.role === 'tool'));
  const toolText = asked.messages.filter((m) => m.role === 'tool').map((m) => m.text).join(' ');
  assert(toolText.includes('blue') && !toolText.includes('red'), `the ask result: ${toolText}`);
  const askReply = await live.transcript(/ASK-REPLY/);
  assert(askReply.includes('blue'), `the transcript's ask reply: ${askReply}`);
  await live.idle();
  await live.shot('07-ask-answered');
  live.note('ask', `answered “blue” on the form card; model got tool result “${toolText.slice(0, 80)}”; transcript shows “${askReply.slice(0, 100)}”`);

  // -- steer --
  seen = (await live.requests(0)).count;
  await live.send('STEER-MARK read the notes');
  await page.locator('.composer.mode-steer').waitFor({ timeout: SLOW });
  await live.modelRequest(seen, 'the steered turn', (request) => request.tools && request.last_user.includes('STEER-MARK'));
  await live.send('STEER-TEXT change course');
  await page.getByText('Steered omp.').waitFor();
  await live.shot('08-steer-sent');
  const steered = await live.modelRequest(seen, 'the steer', (request) => request.messages.some((m) => m.role === 'user' && m.text.includes('STEER-TEXT')));
  const roles = steered.messages.map((m) => m.role);
  const markAt = steered.messages.findIndex((m) => m.role === 'user' && m.text.includes('STEER-MARK'));
  const steerAt = steered.messages.findIndex((m) => m.role === 'user' && m.text.includes('STEER-TEXT'));
  assert(markAt >= 0 && steerAt > markAt, `steer order: ${JSON.stringify(roles)}`);
  const between = roles.slice(markAt + 1, steerAt);
  await live.transcript(/LIVE-REPLY to: STEER-TEXT change course/);
  await live.idle();
  live.note('steer', `steered while busy; the model's request #${steered.index} carries “STEER-TEXT change course” after [${between.join(', ')}] of the running turn`);

  // -- attachment --
  const png = new Uint8Array(await (await fetch(`${stack.control}/png`)).arrayBuffer());
  seen = (await live.requests(0)).count;
  await page.locator('.composer input[type=file]:not([capture])').setInputFiles({ name: 'gradient.png', mimeType: 'image/png', buffer: Buffer.from(png) });
  await page.locator('.attach-chip.done').waitFor();
  await live.shot('09-attachment-ready');
  await live.send('IMG-MARK what is in this picture');
  const withImage = await live.modelRequest(seen, 'the image', (request) => request.tools && request.last_user.includes('IMG-MARK'));
  assert(withImage.images.length === 1, `images: ${withImage.images.length}`);
  const expected = `data:image/png;base64,${Buffer.from(png).toString('base64')}`;
  assert(withImage.images[0] === expected, `the model's image differs (${withImage.images[0]?.slice(0, 60)}…)`);
  const imgReply = await live.transcript(/IMG-REPLY saw 1 image/);
  await live.idle();
  await live.shot('10-attachment-reply');
  live.note('attachment', `${png.length}-byte PNG reached the model byte-identical; transcript shows “${imgReply}”`);

  // -- a big upload through the real relay's device rate limit (1 MiB/s, 4 MiB burst) --
  const socketsBefore = live.sockets.length;
  const closedBefore = live.sockets.filter((entry) => entry.closed).length;
  const bigSize = 12 * 1024 * 1024;
  const big = Buffer.alloc(bigSize);
  for (let i = 0; i < bigSize; i += 4096) big.writeUInt32LE((i * 2654435761) >>> 0, i);
  const uploadStart = Date.now();
  await page.locator('.composer input[type=file]:not([capture])').setInputFiles({ name: 'big.bin', mimeType: 'application/octet-stream', buffer: big });
  await page.locator('.attach-chip.done').waitFor({ timeout: 90_000 });
  const uploadSeconds = (Date.now() - uploadStart) / 1000;
  assert(live.sockets.length === socketsBefore, `the big upload reconnected: ${JSON.stringify(live.sockets)}`);
  assert(live.sockets.filter((entry) => entry.closed).length === closedBefore, 'a socket closed during the big upload (4029?)');
  assert(uploadSeconds > 6, `the 12 MiB upload was not paced (${uploadSeconds}s)`);
  await page.locator('.attach-chip.done .attach-x').click();
  live.note('big-upload', `12 MiB uploaded through the real relay in ${uploadSeconds.toFixed(1)}s with no close or reconnect`);

  // -- push: a finished turn while the app is in the background --
  const before = (await live.ctl<Pushed[]>('/pushes')).length;
  assert(before === 0, `pushes while the app was visible: ${before}`);
  await live.setHidden(true);
  await live.send('PUSH-MARK take your time');
  await live.transcript(/PUSH-REPLY finished after a while/);
  let pushes: Pushed[] = [];
  for (const end = Date.now() + STEP; pushes.length === 0; ) {
    pushes = await live.ctl<Pushed[]>('/pushes');
    if (pushes.length === 0) {
      assert(Date.now() < end, 'no push for the finished turn');
      await Bun.sleep(200);
    }
  }
  await Bun.sleep(3000);
  pushes = await live.ctl<Pushed[]>('/pushes');
  await live.setHidden(false);
  await live.idle();
  assert(pushes.length === 1, `pushes for one finished turn: ${JSON.stringify(pushes)}`);
  const pushed = pushes[0];
  assert(pushed !== undefined && pushed.error === undefined && pushed.payload !== undefined, `the push: ${JSON.stringify(pushed)}`);
  const notification = pushed.payload.notification;
  assert(notification?.title === 'OmpDeck' && typeof notification.navigate === 'string', `the push payload: ${JSON.stringify(pushed.payload)}`);
  live.note('push (delivery)', `one encrypted push to ${pushed.path}, decrypted: ${JSON.stringify(pushed.payload)}`);

  // -- answers from the notification itself --
  await answerFromNotifications(live, stack, page.context());
  const pushCount = (await live.ctl<Pushed[]>('/pushes')).length;

  // -- download --
  await page.getByRole('button', { name: 'Session actions' }).click();
  const [download] = await Promise.all([page.waitForEvent('download', { timeout: SLOW }), page.getByText('Export as HTML').click()]);
  const file = await download.path();
  const html = await Bun.file(file).text();
  assert(html.length > 0 && html.includes('<html'), `the export (${html.length} bytes) is not HTML`);
  // omp embeds the conversation as base64 JSON in <script id="session-data">.
  const embedded = /<script id="session-data" type="application\/json">([A-Za-z0-9+/=]+)<\/script>/.exec(html)?.[1];
  assert(embedded !== undefined, 'the export has no embedded session data');
  assert(Buffer.from(embedded, 'base64').toString('utf8').includes('PROMPT-MARK hello from the phone'), 'the export misses the conversation');
  await live.shot('11-export');
  live.note('download', `export saved as ${download.suggestedFilename()} (${html.length} bytes of HTML with the conversation)`);
  if (await page.locator('.sheet').isVisible()) await page.keyboard.press('Escape');
  await page.locator('.sheet').waitFor({ state: 'detached' });

  // -- terminal: a line typed in Input mode reaches omp as keystrokes (Enter submits it) --
  // The session runs in TSP (chat) mode, so omp draws its UI as APC frames the phone's
  // terminal drops: the reply shows in the transcript, and the terminal never prints frame JSON.
  seen = (await live.requests(0)).count;
  await page.getByRole('button', { name: 'Terminal' }).click();
  const term = page.locator('.term');
  await term.locator('.xterm').waitFor();
  await page.getByRole('button', { name: /Observe/ }).click();
  await page.locator('button.option', { hasText: 'Type into the session' }).click();
  const input = page.getByLabel('Line to send to the terminal');
  await input.fill('TERM-TYPED from the phone');
  await input.press('Enter');
  const typed = await live.modelRequest(seen, 'the typed line', (request) => request.tools && request.last_user.includes('TERM-TYPED'), STEP);
  await page.getByRole('button', { name: 'Back', exact: true }).click();
  await live.transcript(/LIVE-REPLY to: TERM-TYPED from the phone/, STEP);
  // Attach again after the reply: the snapshot replay and the live output both pass the filter.
  await page.getByRole('button', { name: 'Terminal' }).click();
  await term.locator('.xterm').waitFor();
  await Bun.sleep(1000);
  const screen = await term.locator('.xterm-rows').innerText();
  assert(!/"role":"omp\.|\[\["add"/.test(screen), `the terminal printed TSP frame text: ${screen.slice(0, 200)}`);
  await live.shot('12-terminal-typed');
  live.note('terminal', `Input mode; the typed line reached omp (model request #${typed.index}), its reply is in the transcript, and the terminal shows no TSP frame text`);

  // -- console, page errors, CSP --
  const finalPushes = await live.ctl<Pushed[]>('/pushes');
  assert(finalPushes.length === pushCount, `pushes while the app was visible again: ${finalPushes.length - pushCount}`);
  assert(live.csp.length === 0, `CSP violations: ${live.csp.join(' | ')}`);
  assert(live.errors.length === 0, `console/page errors: ${live.errors.join(' | ')}`);
  live.note('csp/console', `0 CSP violations, 0 console errors; ${live.sockets.length} WebSocket(s) opened`);
}
