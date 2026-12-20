// End-to-end run of the phone app against the smoke harness (test/smoke): real build, real Noise
// pairing through the fake relay, real wire codec. `bun run e2e` (exit code 1 on any failure).
//
// Kept outside `bun test` (no `.test.ts` name): it needs Chromium and takes ~30 s.

import { mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { BrowserContext, Locator, Page } from 'playwright-core';
import { launch, persistentPhone, phone } from '../test/smoke/browser.ts';
import { startSmoke } from '../test/smoke/server.ts';
import type { api } from '../src/remote/index.ts';
import * as fixtures from '../test/smoke/fixtures.ts';

const OUT = process.env['E2E_OUT'] ?? '/tmp/pwa-smoke/e2e';
const TIMEOUT = 15_000;
const group = ['tree', 'draft', 'images', 'agents', 'rich', 'attachments', 'pairing', 'audio'].find((name) => process.argv.includes(`--${name}`));
const only = group ? `${group}:` : null;
mkdirSync(OUT, { recursive: true });

const smoke = await startSmoke();
const browser = await launch();
const failures: string[] = [];

/**
 * Runs one scenario in a fresh phone context; it fails on any page or console error, and a
 * failure is recorded with a screenshot.
 */
async function scenario(
  name: string,
  hash: string,
  body: (page: Page, context: BrowserContext) => Promise<void>,
  blockWorkers = false,
  /** A real (non-incognito) profile: the Push API exists there, as on a phone. */
  realProfile = false,
): Promise<void> {
  if (only !== null && !name.startsWith(only)) return;
  const profile = realProfile ? mkdtempSync(join(tmpdir(), 'pwa-e2e-profile-')) : null;
  const context = profile === null ? await phone(browser, blockWorkers) : await persistentPhone(profile);
  context.setDefaultTimeout(TIMEOUT);
  const page = await context.newPage();
  const errors: string[] = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text());
  });
  const started = performance.now();
  try {
    await page.goto(smoke.url(hash));
    await body(page, context);
    if (errors.length > 0) throw new Error(`console errors: ${errors.join(' | ')}`);
    console.log(`✓ ${name} (${Math.round(performance.now() - started)} ms)`);
  } catch (error) {
    const shot = join(OUT, `${name.replace(/\W+/g, '-')}.png`);
    await page.screenshot({ path: shot }).catch(() => undefined);
    failures.push(name);
    console.error(`✗ ${name}: ${error instanceof Error ? error.message : String(error)}\n  screenshot: ${shot}`);
  } finally {
    await context.close();
    if (profile !== null) rmSync(profile, { recursive: true, force: true });
  }
}

async function openSession(page: Page, title: string): Promise<void> {
  await page.getByText(title, { exact: true }).first().click();
  await page.locator('.composer').waitFor();
}

try {
  await scenario('pairing: pair with an invite link', `pair=${smoke.invite}`, async (page) => {
    await page.getByRole('button', { name: 'Pair this phone' }).click();
    await page.getByText('Approve on your desktop').waitFor();
    // The harness approves after ~1 s; the app lands on the session list, online.
    await page.getByText('Refactor tmux launcher').first().waitFor();
    await page.getByText(/Connected/).first().waitFor();
  });

  await scenario('agents: long nested tasks stay inside the accordion', 'route=agents', async (page) => {
    await page.setViewportSize({ width: 320, height: 720 });
    await page.getByRole('button', { name: /6 subagents/ }).click();
    const row = page.locator('.agent-row', { hasText: 'phone-dashboard-expanded-02.png' });
    const filter = page.getByRole('searchbox', { name: 'Filter subagents by task' }).first();
    await filter.fill('phone-dashboard-expanded-02.png');
    await row.waitFor();
    if (await page.locator('.agent-row').count() !== 1) throw new Error('task search did not narrow the agent list');
    await filter.clear();
    const button = row.locator('.subagent');
    await button.waitFor();
    await page.evaluate(() => document.fonts.ready);
    const checkBounds = async () => {
      const overflow = await page.locator('.accordion.open, .agent-row, .subagent, .agent-meta, .agent-panel').evaluateAll((items) =>
        items.filter((item) => item.scrollWidth > item.clientWidth + 1).map((item) => item.className),
      );
      if (overflow.length) throw new Error(`Overflowing subagent content: ${overflow.join(', ')}`);
    };
    await checkBounds();
    await button.click();
    await row.getByRole('button', { name: 'Transcript' }).waitFor();
    await checkBounds();
    const title = row.locator('.agent-name b');
    if (await title.evaluate((el) => el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight)) {
      throw new Error('Expanded task title is clipped');
    }
    await button.click();
    await checkBounds();
  });

  // -- several desktops: one pairing each, one live connection (the active desktop's) --
  const chip = (page: Page, name: string) => page.locator('.desktop-chip', { hasText: name }).first();
  const gatewayConnections = async (page: Page, expected: { first: number; second: number }): Promise<void> => {
    const deadline = Date.now() + TIMEOUT;
    while (smoke.first.gateway.connections !== expected.first || smoke.second.gateway.connections !== expected.second) {
      if (Date.now() > deadline) {
        throw new Error(`device connections: ${smoke.first.label} ${smoke.first.gateway.connections}, ${smoke.second.label} ${smoke.second.gateway.connections}; wanted ${JSON.stringify(expected)}`);
      }
      await page.waitForTimeout(100);
    }
  };
  const openSwitcher = async (page: Page): Promise<void> => {
    await page.locator('.desktop-chip').first().click();
    await page.getByRole('dialog').getByText('Pair another desktop').waitFor();
  };

  await scenario('pair a second desktop, switch between both', 'route=sessions', async (page) => {
    await chip(page, 'Workstation').waitFor();
    await gatewayConnections(page, { first: 1, second: 0 });
    await openSwitcher(page);
    await page.getByRole('dialog').getByRole('button', { name: 'Pair another desktop' }).click();
    await page.getByRole('heading', { name: 'Pair with your desktop' }).waitFor({ state: 'detached' }).catch(() => undefined);
    await page.getByRole('heading', { name: 'Pair another desktop' }).waitFor();
    await page.getByLabel('Pairing link').fill(smoke.second.invite);
    await page.getByText(/Workstation stays paired/).waitFor();
    await page.getByRole('button', { name: 'Pair this desktop' }).click();
    await page.getByText('Approve on your desktop').waitFor();
    await chip(page, 'Laptop').waitFor();
    await page.getByText('Refactor tmux launcher').first().waitFor();
    // The Workstation's connection closed when the Laptop's opened.
    await gatewayConnections(page, { first: 0, second: 1 });

    // Both are listed, the Laptop marked; a tap switches back, with a fresh session list from the Workstation.
    await openSwitcher(page);
    const dialog = page.getByRole('dialog');
    await dialog.locator('button.desktop-option[aria-pressed="true"]', { hasText: 'Laptop' }).waitFor();
    await dialog.locator('button.desktop-option[aria-pressed="false"]', { hasText: 'Workstation' }).click();
    await chip(page, 'Workstation').waitFor();
    await page.getByText('Refactor tmux launcher').first().waitFor();
    await gatewayConnections(page, { first: 1, second: 0 });

    // Settings lists the desktops too.
    await page.getByRole('navigation', { name: 'Main' }).getByRole('button', { name: /Settings/ }).click();
    await page.locator('button.desktop-row', { hasText: 'Laptop' }).click();
    await chip(page, 'Laptop').waitFor();
    await gatewayConnections(page, { first: 0, second: 1 });
  });

  await scenario('a screen is not carried over to the other desktop', 'route=sessions&desktops=2', async (page) => {
    await chip(page, 'Workstation').waitFor();
    await openSession(page, 'Refactor tmux launcher');
    await page.getByLabel('Message').fill('draft for the workstation');
    // A conversation is a pushed screen without the desktop chip: go back, then switch from Settings.
    await page.getByRole('button', { name: 'Back', exact: true }).click();
    await page.getByRole('navigation', { name: 'Main' }).getByRole('button', { name: /Settings/ }).click();
    await page.locator('button.desktop-row', { hasText: 'Laptop' }).click();
    await chip(page, 'Laptop').waitFor();
    if ((await page.locator('.composer').count()) !== 0) throw new Error('the other desktop opened with the previous conversation');
    if ((await page.getByText('draft for the workstation').count()) !== 0) throw new Error('a draft followed the switch');
  });

  await scenario('re-pairing a paired desktop from an invite link replaces it, others stay', 'route=sessions&desktops=2', async (page) => {
    await chip(page, 'Workstation').waitFor();
    await page.evaluate((invite) => {
      location.hash = `#pair=${invite}`;
    }, smoke.first.invite);
    await page.getByRole('heading', { name: 'Pair again with Workstation' }).waitFor();
    await page.getByText(/replaces this phone’s pairing with Workstation/).waitFor();
    // Nothing dropped yet: the live connection is still the Workstation's.
    await gatewayConnections(page, { first: 1, second: 0 });
    await page.getByRole('button', { name: 'Replace pairing' }).click();
    await page.getByText('Approve on your desktop').waitFor();
    await chip(page, 'Workstation').waitFor();
    await openSwitcher(page);
    const options = page.getByRole('dialog').locator('button.desktop-option');
    const names = await options.allInnerTexts();
    if (names.length !== 2 || names.filter((text) => text.includes('Workstation')).length !== 1 || names.filter((text) => text.includes('Laptop')).length !== 1) {
      throw new Error(`desktops after re-pairing: ${JSON.stringify(names)}`);
    }
  });

  await scenario('an invite link for a new desktop opened while the app runs keeps the others', 'route=sessions', async (page) => {
    await chip(page, 'Workstation').waitFor();
    await page.evaluate((invite) => {
      location.hash = `#pair=${invite}`;
    }, smoke.second.invite);
    await page.getByRole('heading', { name: 'Pair another desktop' }).waitFor();
    await page.getByText(/Workstation stays paired/).waitFor();
    await gatewayConnections(page, { first: 1, second: 0 });
    // Cancel: back to the Workstation, still connected.
    await page.getByRole('button', { name: 'Cancel' }).click();
    await chip(page, 'Workstation').waitFor();
    await gatewayConnections(page, { first: 1, second: 0 });
  });

  await scenario('pairing: forget one desktop, switch to the next, forget the last', 'route=sessions&desktops=2', async (page) => {
    await chip(page, 'Workstation').waitFor();
    const forgetHere = async (): Promise<void> => {
      await page.getByRole('navigation', { name: 'Main' }).getByRole('button', { name: /Settings/ }).click();
      await page.locator('button.hub-row', { hasText: 'This device' }).click();
      await page.getByRole('button', { name: 'Forget on this phone only' }).click();
      await page.getByRole('button', { name: 'Forget', exact: true }).click();
    };
    await forgetHere();
    await chip(page, 'Laptop').waitFor();
    await gatewayConnections(page, { first: 0, second: 1 });
    await page.getByText('Refactor tmux launcher').first().waitFor().catch(() => undefined);
    await forgetHere();
    await page.getByRole('heading', { name: 'Pair with your desktop' }).waitFor();
    await page.getByText(/Mobile access → Devices → Pair device/).waitFor();
    await page.screenshot({ path: join(OUT, 'pairing-screen.png'), scale: 'css' });
    await gatewayConnections(page, { first: 0, second: 0 });
  });

  await scenario('a notification tap for the other desktop switches to it and opens its session', 'route=sessions&desktops=2', async (page) => {
    await chip(page, 'Workstation').waitFor();
    // What the service worker opens (or posts) for a push from the Laptop: its id first, then the route.
    await page.evaluate((id) => {
      location.hash = `#d=${id}&s=s-convo`;
    }, smoke.second.id);
    await page.locator('.composer').waitFor();
    await gatewayConnections(page, { first: 0, second: 1 });
    await page.getByRole('button', { name: 'Back', exact: true }).click();
    await chip(page, 'Laptop').waitFor();
    // A link naming a desktop this phone is not paired with is ignored: still on the Laptop, nothing opened.
    await page.evaluate(() => {
      location.hash = `#d=${'ee'.repeat(32)}&s=s-idle`;
    });
    await page.waitForTimeout(300);
    await chip(page, 'Laptop').waitFor();
    if ((await page.locator('.composer').count()) !== 0) throw new Error('a link for an unpaired desktop opened a conversation');
    await gatewayConnections(page, { first: 0, second: 1 });
  });

  await scenario('a version 1 pairing migrates without pairing again', 'route=sessions&legacy=1', async (page) => {
    await chip(page, 'Workstation').waitFor();
    await page.getByText('Refactor tmux launcher').first().waitFor();
    await gatewayConnections(page, { first: 1, second: 0 });
  });

  // -- the upgrade while the old app is still open in another window --
  // Version 1 keeps its IndexedDB connection for the page's life and cannot be told to let go, so it
  // blocks the new version's upgrade of the database. The holder page (test/smoke/holder.ts) stands
  // in for it. The first page of each scenario installs the worker, as the app does on its first run.
  const holderUrl = new URL('/__smoke/holder', smoke.url('')).href;
  const controlled = (page: Page) => page.waitForFunction(() => navigator.serviceWorker.controller !== null);
  const watch = (page: Page, errors: string[]) => {
    page.on('pageerror', (error) => errors.push(error.message));
    page.on('console', (message) => {
      if (message.type() === 'error') errors.push(message.text());
    });
  };

  await scenario('an old window holding the database is reloaded by the worker, and the new app boots paired', 'route=sessions', async (page, context) => {
    await controlled(page);
    // This window becomes the old app: it drops the new database and holds version 1 instead.
    await page.goto(holderUrl);
    await page.locator('body[data-holding="yes"]').waitFor({ state: 'attached' });
    if (!(await page.evaluate(() => navigator.serviceWorker.controller !== null))) throw new Error('the old window is not controlled by the worker');
    const errors: string[] = [];
    const fresh = await context.newPage();
    watch(fresh, errors);
    await fresh.goto(smoke.url('route=sessions&legacy=1'));
    await chip(fresh, 'Workstation').waitFor();
    await fresh.getByText('Refactor tmux launcher').first().waitFor();
    // The worker reloaded the old window: it ran again and let go.
    await page.waitForFunction(() => document.body?.dataset['loads'] === '2');
    if (errors.length > 0) throw new Error(`console errors: ${errors.join(' | ')}`);
  });

  await scenario('an old window the worker cannot reload: the app says it is finishing the update and boots once that window closes', 'route=sessions', async (page, context) => {
    await controlled(page);
    await page.goto('about:blank');
    // Not controlled by the worker (it is bypassed for this page), so it cannot be navigated.
    const old = await context.newPage();
    const session = await context.newCDPSession(old);
    await session.send('Network.enable');
    await session.send('Network.setBypassServiceWorker', { bypass: true });
    await old.goto(holderUrl);
    await old.locator('body[data-holding="yes"]').waitFor({ state: 'attached' });
    if (await old.evaluate(() => navigator.serviceWorker.controller !== null)) throw new Error('the old window is controlled by the worker');
    const errors: string[] = [];
    const fresh = await context.newPage();
    watch(fresh, errors);
    await fresh.goto(smoke.url('route=sessions&legacy=1'));
    await fresh.getByRole('heading', { name: 'Finishing the update…' }).waitFor();
    await fresh.getByText('close the other OmpDeck tabs').waitFor();
    // Give the worker its chance: the window stays as it was.
    await fresh.waitForTimeout(500);
    if ((await old.evaluate(() => document.body.dataset['loads'])) !== '1') throw new Error('the worker reloaded a window it does not control');
    if ((await fresh.locator('.desktop-chip').count()) !== 0) throw new Error('the app booted while the database was blocked');
    await old.close();
    await chip(fresh, 'Workstation').waitFor();
    await fresh.getByText('Refactor tmux launcher').first().waitFor();
    if (errors.length > 0) throw new Error(`console errors: ${errors.join(' | ')}`);
  });

  // -- Web Push per desktop: each desktop's subscription is on its own registration (/d/<id>/) --
  await scenario(
    'push: each desktop subscribes on its own service-worker registration; forgetting one removes only its own',
    'route=settings&desktops=2',
    async (page, context) => {
      await context.grantPermissions(['notifications'], { origin: smoke.origin });
      // The real push service is out of reach of headless Chromium: one fake subscription per registration's PushManager.
      await page.evaluate(() => {
        const subs = new WeakMap<object, PushSubscription>();
        const make = (n: number, key: ArrayBuffer): PushSubscription =>
          ({
            endpoint: `https://push.example/${n}`,
            expirationTime: null,
            options: { userVisibleOnly: true, applicationServerKey: key },
            getKey: () => new Uint8Array([1, 2, 3]).buffer,
            unsubscribe: async function (this: PushSubscription) {
              for (const manager of [...registry]) if (subs.get(manager) === this) subs.delete(manager);
              return true;
            },
            toJSON: () => ({ endpoint: `https://push.example/${n}`, expirationTime: null, keys: { p256dh: 'AQID', auth: 'AQID' } }),
          }) as unknown as PushSubscription;
        const registry = new Set<object>();
        let count = 0;
        PushManager.prototype.subscribe = async function (options?: PushSubscriptionOptionsInit): Promise<PushSubscription> {
          registry.add(this);
          const key = options?.applicationServerKey;
          const buffer = key instanceof ArrayBuffer ? key : key !== null && key !== undefined && typeof key !== 'string' ? (key as ArrayBufferView).buffer.slice(0) as ArrayBuffer : new ArrayBuffer(0);
          const made = make(++count, buffer);
          subs.set(this, made);
          return made;
        };
        PushManager.prototype.getSubscription = async function (): Promise<PushSubscription | null> {
          return subs.get(this) ?? null;
        };
      });
      const scopes = () =>
        page.evaluate(async () => {
          const found: { scope: string; subscribed: boolean }[] = [];
          for (const registration of await navigator.serviceWorker.getRegistrations()) {
            found.push({ scope: new URL(registration.scope).pathname, subscribed: (await registration.pushManager.getSubscription()) !== null });
          }
          return found.sort((a, b) => a.scope.localeCompare(b.scope));
        });
      const notifications = async (): Promise<void> => {
        await page.getByRole('navigation', { name: 'Main' }).getByRole('button', { name: /Settings/ }).click();
        await page.locator('button.hub-row', { hasText: 'Notifications' }).click();
        await page.getByRole('switch', { name: 'Push notifications' }).waitFor();
      };

      await chip(page, 'Workstation').waitFor();
      await page.evaluate(() => navigator.serviceWorker.ready);
      await notifications();
      await page.getByRole('switch', { name: 'Push notifications' }).click();
      await page.getByText('subscribed', { exact: true }).waitFor();
      let found = await scopes();
      const subscribed = found.filter((entry) => entry.subscribed).map((entry) => entry.scope);
      if (subscribed.length !== 1 || subscribed[0] !== `/d/${smoke.first.id}/`) throw new Error(`after enabling push for the Workstation: ${JSON.stringify(found)}`);

      // The Laptop is its own desktop: not subscribed until its own switch is turned on.
      await page.getByRole('button', { name: 'Back', exact: true }).click();
      await page.locator('button.desktop-row', { hasText: 'Laptop' }).click();
      await chip(page, 'Laptop').waitFor();
      await notifications();
      await page.getByText('not subscribed', { exact: true }).waitFor();
      await page.getByRole('switch', { name: 'Push notifications' }).click();
      await page.getByText('subscribed', { exact: true }).waitFor();
      found = await scopes();
      const both = found.filter((entry) => entry.subscribed).map((entry) => entry.scope).sort();
      if (JSON.stringify(both) !== JSON.stringify([`/d/${smoke.first.id}/`, `/d/${smoke.second.id}/`].sort())) throw new Error(`after enabling push for both: ${JSON.stringify(found)}`);

      // Forget the Laptop: its registration goes, the Workstation's stays subscribed.
      await page.getByRole('button', { name: 'Back', exact: true }).click();
      await page.locator('button.hub-row', { hasText: 'This device' }).click();
      await page.getByRole('button', { name: 'Forget on this phone only' }).click();
      await page.getByRole('button', { name: 'Forget', exact: true }).click();
      await chip(page, 'Workstation').waitFor();
      const deadline = Date.now() + TIMEOUT;
      for (;;) {
        found = await scopes();
        if (!found.some((entry) => entry.scope === `/d/${smoke.second.id}/`)) break;
        if (Date.now() > deadline) throw new Error(`the Laptop's registration survived forgetting it: ${JSON.stringify(found)}`);
        await page.waitForTimeout(100);
      }
      const left = found.filter((entry) => entry.subscribed).map((entry) => entry.scope);
      if (left.length !== 1 || left[0] !== `/d/${smoke.first.id}/`) throw new Error(`after forgetting the Laptop: ${JSON.stringify(found)}`);
    },
    false,
    true,
  );

  const treeSession = 's-idle';
  const treeTitle = 'Refactor tmux launcher';
  const treeConversation = `route=conversation&session=${treeSession}&title=${encodeURIComponent(treeTitle)}`;
  const gw = smoke.gateway;
  {
    const old = gw.extraItems.get(treeSession);
    const markdown = '# Release plan\n\n- **Build** `desktop`\n- Test';
    const read = (path: string): api.Item[] => [
      { type: 'tool_call', name: 'read', call_id: path, args: JSON.stringify({ path }), args_value: { path }, intent: null, summary: path },
      { type: 'tool_result', name: 'read', call_id: path, text: markdown, is_error: false, truncated: false },
    ];
    gw.extraItems.set(treeSession, [
      { type: 'irc', from: null, agent: 'Reviewer', text: '**Ready** to ship `v2`.\n\n- Tests passed', note: 'progress; its reply follows later' },
      ...read('Release.md'), ...read('Literal.md:2-3'),
    ]);
    await scenario('rich: IRC, document source and literal ranges', treeConversation, async (page, context) => {
      const card = page.locator('.notice-card.irc', { hasText: 'Reviewer' });
      await card.locator('strong', { hasText: 'Ready' }).waitFor();
      await card.locator('code', { hasText: 'v2' }).waitFor();
      await card.locator('li', { hasText: 'Tests passed' }).waitFor();
      const doc = page.locator('.tv-card', { hasText: 'Release.md' });
      await doc.locator('.tv-head').click();
      await doc.locator('strong', { hasText: 'Build' }).waitFor();
      await context.grantPermissions(['clipboard-read', 'clipboard-write']);
      await doc.getByRole('button', { name: 'Copy', exact: true }).tap();
      if (await page.evaluate(() => navigator.clipboard.readText()) !== markdown) throw new Error('document copy lost markup');
      const mode = doc.getByRole('switch', { name: 'Raw source' });
      if (await mode.isChecked() || await mode.innerText() !== 'Preview') throw new Error('Expected only Preview on the switch');
      await mode.tap();
      if (!await mode.isChecked() || await mode.innerText() !== 'Raw') throw new Error('Expected only Raw on the switch');
      await doc.locator('pre', { hasText: '**Build**' }).waitFor();
      if (await doc.locator('.prose-source').textContent() !== markdown) throw new Error('Raw changed the source');
      await mode.screenshot({ path: join(OUT, 'markdown-raw.png'), animations: 'disabled' });
      await mode.press('Space');
      if (await mode.isChecked()) throw new Error('Switch did not return to preview');
      await doc.locator('li', { hasText: 'Test' }).waitFor();
      const range = page.locator('.tv-card', { hasText: 'Literal.md' });
      await range.locator('.tv-head').click();
      await range.locator('pre', { hasText: '**Build**' }).waitFor();
      if (await range.locator('h1').count()) throw new Error('range was parsed as a document');
      await page.screenshot({ path: join(OUT, 'markdown-irc.png') });
    });
    if (old === undefined) gw.extraItems.delete(treeSession);
    else gw.extraItems.set(treeSession, old);
    gw.prose = (session, entry) => session === treeSession && entry === null ? markdown : 'Unexpected entry';
    await scenario('rich: first prompt is a document only in the detail sheet', 'route=manager', async page => {
      await page.locator('.inv-card', { hasText: treeTitle }).locator('.inv-title').click();
      await page.locator('.session-prose li strong', { hasText: 'Build' }).waitFor();
      await page.locator('.session-prose').getByRole('switch', { name: 'Raw source' }).tap();
      if (await page.locator('.session-prose pre').textContent() !== markdown) throw new Error('first prompt was flattened');
    });
    gw.prose = null;
    await scenario('agents: latest reply can be expanded and closed', 'route=agents', async page => {
      const card = page.locator('.fleet-card', { hasText: treeTitle });
      const button = card.getByRole('button', { name: /Latest reply/ });
      await button.tap();
      await card.locator('.session-prose .prose').waitFor();
      await button.tap();
      await card.locator('.snippet').waitFor();
    });
  }
  const sample = fixtures.tree(gw.t0, treeSession, 'default', null, 1).nodes[0];
  if (sample === undefined) throw new Error('missing tree fixture');
  const windowNodes: api.TreeNode[] = Array.from({ length: 60 }, (_, i) => ({
    ...sample, id: `window-${i}`, parent: i === 0 ? null : `window-${i - 1}`, text: `Window entry ${i}`,
  }));
  const treeRequests: Extract<api.Op, { op: 'tree' }>[] = [];
  const extraBeforeTree = gw.extraItems.get(treeSession);
  try {
    gw.treeNav = true;
    const previews: (string | null)[] = [];
    gw.prose = (session, entry) => {
      if (session !== treeSession) throw new Error('wrong preview session');
      previews.push(entry);
      return `**Detail ${entry}**\n\n- first\n- second`;
    };
    let leaf = 'window-45';
    gw.treeListing = (op) => {
      treeRequests.push(op);
      const [start, end] = op.cursor === 'b-24' ? [0, 24] : op.cursor === 't-54' ? [54, 60] : [24, 54];
      return {
        type: 'tree', nodes: windowNodes.slice(start, end), active_leaf: leaf, truncated: false, total: windowNodes.length,
        prev_cursor: start === 0 ? null : `b-${start}`,
        next_cursor: end === windowNodes.length ? null : `t-${end}`,
      };
    };
    gw.navigate = (op) => {
      if (op.entry === 'window-43') {
        return { type: 'moved', leaf, before_prompt: false, editor_text: null, dropped_images: 0, message: 'Already at this point' };
      }
      leaf = op.entry === 'window-42' ? 'window-41' : op.entry;
      gw.extraItems.set(treeSession, [{ type: 'user', text: 'Reached the new branch', from_agent: false, at_unix_ms: null }]);
      gw.changed('transcript');
      return {
        type: 'moved', leaf, before_prompt: op.entry === 'window-42', dropped_images: op.entry === 'window-42' ? 1 : 0,
        editor_text: op.entry === 'window-42' ? 'Original prompt text' : null, message: null,
      };
    };
    await scenario('tree: windowed paging, no-op notice, branch jump and existing draft', treeConversation, async (page) => {
      gw.extraItems.set(treeSession, [{ type: 'user', text: 'Abandoned turn', from_agent: false, at_unix_ms: null }]);
      gw.changed('transcript');
      await page.getByText('Abandoned turn', { exact: true }).waitFor();
      await page.getByLabel('Message').fill('Keep my phone draft');
      await page.getByRole('button', { name: 'Session actions' }).click();
      await page.getByRole('button', { name: /Session tree/ }).click();

      const body = page.locator('.tree-screen .body');
      const here = body.locator('#tree-here');
      await here.getByText('◉ you are here').waitFor();
      const centered = await here.evaluate((row) => {
        const viewport = row.closest('.body')?.getBoundingClientRect();
        const rect = row.getBoundingClientRect();
        return viewport !== undefined && Math.abs(rect.top + rect.bottom - viewport.top - viewport.bottom) < 80;
      });
      if (!centered || (await page.locator('.tree-screen .count').innerText()) !== '60') throw new Error('initial window did not center the leaf or show the total');
      const earlier = page.getByRole('button', { name: 'Load earlier entries' });
      const first = page.getByRole('button', { name: 'You: Window entry 24', exact: true });
      await earlier.scrollIntoViewIfNeeded();
      const top = (await first.boundingBox())?.y;
      await earlier.click();
      await page.getByRole('button', { name: 'You: Window entry 0', exact: true }).waitFor();
      const newTop = (await first.boundingBox())?.y;
      if (top === undefined || newTop === undefined || Math.abs(top - newTop) > 4) throw new Error(`prepend shifted the old window: ${top} → ${newTop}`);
      await page.getByRole('button', { name: 'Load more entries' }).click();
      await page.getByRole('button', { name: 'You: Window entry 59', exact: true }).waitFor();
      await page.getByRole('button', { name: 'Conversation', exact: true }).click();
      await page.getByRole('button', { name: 'You: Window entry 0', exact: true }).waitFor({ state: 'detached' });

      if (previews.length) throw new Error('tree fetched full text before selection');
      await page.getByRole('button', { name: 'You: Window entry 43', exact: true }).click();
      await page.locator('.session-prose strong', { hasText: 'Detail window-43' }).waitFor();
      await page.locator('.session-prose li', { hasText: 'second' }).waitFor();
      await page.getByRole('button', { name: /Go here/ }).click();
      await page.getByText('Already at this point', { exact: true }).waitFor();
      await page.getByRole('dialog').getByRole('button', { name: 'Close' }).click();
      await page.getByRole('button', { name: 'You: Window entry 42', exact: true }).click();
      await page.getByRole('button', { name: /Go here/ }).click();
      await page.getByText(/Moved before that prompt — its text is in the composer.*1 image of that prompt was not carried over/).waitFor();
      const message = await page.getByLabel('Message').inputValue();
      if (message !== 'Original prompt text\n\nKeep my phone draft') throw new Error(`jump lost the composer text: ${JSON.stringify(message)}`);
      await page.getByText('Reached the new branch', { exact: true }).waitFor();
      await page.getByText('Abandoned turn', { exact: true }).waitFor({ state: 'detached' });
      await page.getByRole('button', { name: 'Session actions' }).click();
      await page.getByRole('button', { name: /Session tree/ }).click();
      await page.locator('#tree-here').getByRole('button', { name: 'You: Window entry 41', exact: true }).waitFor();
      await page.getByRole('button', { name: 'Back', exact: true }).click();
      await page.getByLabel('Message').waitFor();
      await page.getByRole('button', { name: 'Back', exact: true }).click();
      await page.getByRole('navigation', { name: 'Main' }).waitFor();

      // StrictMode may repeat a mount's initial request in this unminified build.
      const ops = treeRequests.map((op) => JSON.stringify([op.filter, op.cursor ?? null, op.at_leaf ?? null]))
        .filter((op, i, all) => op !== all[i - 1]);
      const wanted = [
        ['default', null, true], ['default', 'b-24', null], ['default', 't-54', null], ['conversation', null, true],
        ['default', null, true],
      ];
      if (JSON.stringify(ops) !== JSON.stringify(wanted.map((op) => JSON.stringify(op)))) throw new Error(`unexpected tree requests: ${ops.join(', ')}`);
    });

    await scenario('tree: jump from the fleet replaces the tree with the live conversation', 'route=sessions', async (page) => {
      await page.getByRole('button', { name: `Actions for ${treeTitle}`, exact: true }).first().click();
      await page.getByRole('button', { name: /Session tree/ }).click();
      await page.getByRole('button', { name: 'You: Window entry 38', exact: true }).click();
      await page.getByRole('button', { name: /Go here/ }).click();
      await page.getByText('Moved there — new prompts continue from this point', { exact: true }).waitFor();
      await page.getByLabel('Message').waitFor();
      await page.getByRole('button', { name: 'Back', exact: true }).click();
      await page.getByRole('navigation', { name: 'Main' }).waitFor();
    });

    await scenario('tree: leaving a pending jump keeps the new route and receives its outcome', treeConversation, async (page) => {
      const pending = Promise.withResolvers<void>();
      gw.navigateDelay = pending.promise;
      try {
        await page.getByLabel('Message').fill('Kept while the request is pending');
        await page.getByRole('button', { name: 'Session actions' }).click();
        await page.getByRole('button', { name: /Session tree/ }).click();
        await page.getByRole('button', { name: 'You: Window entry 42', exact: true }).click();
        await page.getByRole('button', { name: /Go here/ }).click();
        await page.getByRole('button', { name: 'Moving…', disabled: true }).waitFor();
        await page.goBack();
        await page.getByRole('button', { name: '± Changes', exact: true }).click();
        await page.getByText('Changes', { exact: true }).waitFor();
        const route = await page.evaluate(() => JSON.stringify(history.state.stack));

        pending.resolve();
        await page.getByText(/Moved before that prompt — its text is in the composer/).waitFor();
        if (await page.evaluate(() => JSON.stringify(history.state.stack)) !== route) throw new Error('late jump replaced or popped the current route');
        await page.getByText('Changes', { exact: true }).waitFor();
        await page.getByRole('button', { name: 'Back', exact: true }).click();
        const message = await page.getByLabel('Message').inputValue();
        if (message !== 'Original prompt text\n\nKept while the request is pending') throw new Error(`late jump lost its prefill: ${JSON.stringify(message)}`);
      } finally {
        pending.resolve();
        gw.navigateDelay = null;
      }
    });

    await scenario('tree: a late jump after controller reuse opens only the moved session', 'route=sessions', async (page) => {
      const pending = Promise.withResolvers<void>();
      const original = gw.liveSessions().find((entry) => entry.session === treeSession);
      if (original === undefined) throw new Error('missing original live session');
      gw.navigateDelay = pending.promise;
      try {
        const actions = page.getByRole('button', { name: `Actions for ${treeTitle}`, exact: true }).first();
        await actions.click();
        await page.getByRole('button', { name: /Session tree/ }).click();
        await page.getByRole('button', { name: 'You: Window entry 42', exact: true }).click();
        await page.getByRole('button', { name: /Go here/ }).click();
        const dialog = page.getByRole('dialog');
        const forkHere = dialog.getByRole('button', { name: /Fork here/ });
        if (!await forkHere.isDisabled()) throw new Error('the jump is not pending');
        gw.liveOverrides.set(treeSession, {
          ...original, session: 's-reused', title: 'Replacement session',
          live: { ...original.live, generation: original.live.generation + 1 },
        });
        gw.changed('live');
        await dialog.getByText('Go here needs the session running.').waitFor();
        pending.resolve();

        await page.getByText(/Moved before that prompt — its text was not applied because the session is no longer running there/).waitFor();
        await page.getByRole('button', { name: 'Resume', exact: true }).waitFor();
        const route = await page.evaluate(() => history.state.stack);
        if (JSON.stringify(route) !== JSON.stringify([{ kind: 'conversation', session: treeSession, liveKey: null, title: treeTitle }])) {
          throw new Error(`late jump attached the moved session to the reused controller: ${JSON.stringify(route)}`);
        }
        await page.getByRole('button', { name: 'Back', exact: true }).click();
        await openSession(page, 'Replacement session');
        if (await page.getByLabel('Message').inputValue() !== '') throw new Error('the moved prompt leaked into the replacement session');
      } finally {
        pending.resolve();
        gw.navigateDelay = null;
        gw.liveOverrides.delete(treeSession);
      }
    });
  } finally {
    gw.treeNav = false;
    gw.prose = null;
    gw.treeListing = null;
    gw.navigate = null;
    if (extraBeforeTree === undefined) gw.extraItems.delete(treeSession);
    else gw.extraItems.set(treeSession, extraBeforeTree);
  }

  // -- reply image previews (`bun run e2e --images` runs only these): a gateway that sends `previews`
  // for a standalone <img> line of an assistant text and of a `write out://` reply --
  const imagesSession = 's-convo';
  const imagesConversation = `route=conversation&session=${imagesSession}&title=Ship%20mobile%20relay`;
  if (!group || group === 'agents') {
    const previous = gw.extraItems.get(imagesSession);
    const call = (name: string, args: api.JsonValue): api.Item => ({
      type: 'tool_call', call_id: name, name, args: JSON.stringify(args), args_value: args, summary: name, intent: null,
    });
    gw.extraItems.set(imagesSession, [
      call('task', { tasks: [{ name: 'PwaCore', agent: 'implement-heavy', task: 'Check the protocol' }, { id: 'PwaHarness.Scout', agent: 'scout' }] }),
      { type: 'tool_result', name: 'task', call_id: 'task', text: '', is_error: false, truncated: false,
        details: { results: [{ id: 'Historical', resolvedModel: 'provider/previous-model', thinkingLevel: 'max', exitCode: 0 }] } },
      { type: 'tool_call', call_id: 'async', name: 'task', args: '{}', intent: null, summary: 'Check the relay' },
      { type: 'tool_result', call_id: 'async', name: 'task', text: '', is_error: false, truncated: false,
        details: { progress: [{ id: 'PwaHarness', agent: 'implement-heavy', status: 'running' }] } },
      call('wait', {}),
      { type: 'tool_result', call_id: 'wait', name: 'wait', text: '', is_error: false, truncated: false,
        details: { jobs: [{ id: 'PwaCore', label: 'PwaCore', type: 'task', status: 'completed' }] } },
      call('read', { path: 'agent://PwaCore' }),
      call('write', { path: 'agent://PwaHarness.Scout?progress', content: 'Check the build' }),
      { type: 'irc', from: 'child', agent: 'PwaCore', text: 'Ready to review', note: null },
      { type: 'notice', kind: 'async-result', text: '<task-result id=\"PwaCore\">\\nComplete\\n</task-result>' },
    ]);
    try {
      await scenario('agents: task, message and transcript headers identify the right model and effort', imagesConversation, async page => {
        await page.setViewportSize({ width: 320, height: 780 });
        const task = page.locator('.tv-head:has(.task-summary)').filter({ hasText: 'Historical' });
        const check = async (scope: Locator, model: string, effort: string) => {
          await scope.getByText(model, { exact: true }).waitFor();
          if (await scope.locator('.agent-effort').first().textContent() !== effort) throw new Error(`wrong effort for ${model}`);
        };
        await check(task.locator('.task-identity').filter({ hasText: 'PwaCore' }), 'claude-sonnet-4-5', 'medium');
        await check(task.locator('.task-identity').filter({ hasText: 'Scout' }), 'claude-haiku-4-5', 'medium');
        await check(task.locator('.task-identity').filter({ hasText: 'Historical' }), 'previous-model', 'max');
        await check(page.locator('.tv-head').filter({ hasText: 'agent://PwaCore' }), 'claude-sonnet-4-5', 'medium');
        await check(page.locator('.tv-head').filter({ hasText: '→ PwaHarness.Scout' }), 'claude-haiku-4-5', 'medium');
        await check(page.locator('.irc').filter({ hasText: 'PwaCore' }), 'claude-sonnet-4-5', 'medium');
        await check(page.locator('.notice-card:not(.irc)').filter({ hasText: 'PwaCore' }), 'claude-sonnet-4-5', 'medium');
        if (await page.locator('.irc').filter({ hasText: 'PwaFleet' }).locator('.agent-facts').count()) throw new Error('unknown agent inherited another model');
        const progress = page.locator('.tv-card:has(.task-summary)').filter({ hasText: 'PwaHarness' }).filter({ hasNotText: 'Historical' });
        await check(progress.locator('.tv-head'), 'claude-sonnet-4-5', 'medium');
        await progress.locator('.tv-head').tap();
        await check(progress.locator('.tv-body'), 'claude-sonnet-4-5', 'medium');
        const waitCard = page.locator('.tv-card').filter({ has: page.locator('.tv-name', { hasText: 'wait' }) });
        await waitCard.locator('.tv-head').tap();
        await check(waitCard.locator('.tv-body'), 'claude-sonnet-4-5', 'medium');
        await task.evaluate(el => el.scrollIntoView({ block: 'center' }));
        await page.screenshot({ path: join(OUT, 'agent-identities.png') });
        await task.tap();
        const expanded = page.locator('.tv-card:has(.task-summary)').filter({ hasText: 'Historical' }).locator('.tv-body');
        await check(expanded.locator('.tv-row').filter({ hasText: 'Historical' }), 'previous-model', 'max');
        const clipped = await page.locator('.task-identity, .agent-facts, .tv-sum:has(.agent-facts), .tv-row:has(.agent-facts)').evaluateAll(
          els => els.some(el => el.scrollWidth > el.clientWidth + 1));
        if (clipped) throw new Error('agent metadata overflows a narrow screen');
        await expanded.getByRole('button', { name: /PwaHarness>Scout/ }).tap();
        await check(page.locator('.top').filter({ hasText: 'PwaHarness.Scout' }), 'claude-haiku-4-5', 'medium');
      });
    } finally {
      if (previous) gw.extraItems.set(imagesSession, previous);
      else gw.extraItems.delete(imagesSession);
    }
  }
  const imagesAlt = 'English and Korean bilingual captions wrapping at sentence boundaries, shown as a long description that must wrap on a phone';
  const imagesOutAlt = 'Out reply image';
  const imagesCodeSample = '<img src="sample/in-code.png" alt="code sample">';
  const imagesInline = 'Inline <img src="inline.png"> stays literal text.';
  const imagesRawPath = 'A youtube rvx/work/port-out/yt-163-m160/device/caption-pair.png';
  const outTag = `<IMG\n SRC = "out/shot.png" alt="${imagesOutAlt}" loading="lazy">`;
  const imagesOutArgs = {
    path: 'out://reply.md',
    content: `Out reply start\n\`\`\`html\n<figure>${outTag}<figcaption>Out figure caption</figcaption></figure>\n\`\`\`\nOut reply **tail** text.`,
  };
  const extraBeforeImages = gw.extraItems.get(imagesSession);
  if (only === null || only === 'rich:') {
    const html = '<style>.tile{display:flex;padding:24px;background:var(--accent);color:#111}</style><section class="tile"><b>Preview &amp; copy</b></section>';
    const svg = '<svg viewBox="0 0 600 180"><rect width="600" height="180" fill="var(--c3)"/><text x="25" y="100" font-size="40">Zoom this drawing</text></svg>';
    const rejected = [
      '<script>document.title="unexpected"</script>',
      '<div onclick="alert(1)">Not interactive</div>',
      '<img src="/drawing-probe">',
      '<style>div{background:url(/drawing-probe)}</style><div>CSS</div>',
      '<svg><image href="/drawing-probe"/></svg>',
      '<iframe src="/drawing-probe"></iframe>',
    ];
    gw.extraItems.set(imagesSession, [{
      type: 'assistant', model: 'demo', at_unix_ms: null,
      text: ['```html', html, '```', '~~~SVG', svg, '~~~', ...rejected.flatMap(s => ['```html', s, '```']),
        '```htm', '<b>Incomplete fence</b>'].join('\n'),
    }]);
    await scenario('rich: static HTML and SVG, copy, narrow screen, pinch and pan', imagesConversation, async (page, context) => {
      await page.setViewportSize({ width: 320, height: 720 });
      const cards = page.locator('.drawing');
      const first = cards.nth(0);
      const second = cards.nth(1);
      await first.locator('.tile b', { hasText: 'Preview & copy' }).waitFor();
      await second.locator('svg text', { hasText: 'Zoom this drawing' }).waitFor();
      if (await cards.locator('.drawing-thumb').count() !== 2 || await cards.locator('pre').count() !== rejected.length)
        throw new Error('unsafe drawing previewed or safe drawing rejected');
      await page.locator('.tr-md pre code', { hasText: 'Incomplete fence' }).waitFor();
      if (await page.evaluate(() => performance.getEntriesByType('resource').some(r => r.name.includes('drawing-probe'))))
        throw new Error('drawing requested a resource');
      await first.evaluate(el => el.scrollIntoView({ behavior: 'instant', block: 'start' }));
      await page.screenshot({ path: join(OUT, 'rich-drawings.png'), scale: 'css' });
      await first.getByText('Source', { exact: true }).tap();
      if (await first.locator('pre code').textContent() !== html) throw new Error('markup changed in source mode');
      await context.grantPermissions(['clipboard-read', 'clipboard-write']);
      await first.getByText('Copy', { exact: true }).tap();
      await first.getByText('Copied', { exact: true }).waitFor();
      if (await page.evaluate(() => navigator.clipboard.readText()) !== html) throw new Error('copied rendered text instead of source');
      if (await cards.evaluateAll(nodes => nodes.some(n => n.scrollWidth > n.clientWidth + 1 || n.getBoundingClientRect().right > innerWidth)))
        throw new Error('preview overflows phone');
      await first.getByText('Preview', { exact: true }).tap();
      await first.locator('.tile').waitFor();
      await second.getByRole('button', { name: 'Enlarge preview' }).tap();
      const viewer = page.getByRole('dialog', { name: 'Drawing preview' });
      const surface = viewer.locator('.drawing-surface');
      await surface.waitFor();
      const transform = () => surface.evaluate(el => {
        const m = new DOMMatrix(getComputedStyle(el).transform);
        return { scale: m.a, x: m.e };
      });
      const fit = await transform();
      await page.screenshot({ path: join(OUT, 'rich-viewer.png'), scale: 'css' });
      const cdp = await context.newCDPSession(page);
      const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', ...xs: number[]) =>
        cdp.send('Input.dispatchTouchEvent', { type, touchPoints: xs.map((x, id) => ({ x, y: 350, id })) });
      await touch('touchStart', 120, 200);
      await touch('touchMove', 45, 275);
      await touch('touchEnd');
      const zoom = await transform();
      if (zoom.scale <= fit.scale * 1.5) throw new Error('pinch did not zoom');
      await touch('touchStart', 160);
      await touch('touchMove', 215);
      await touch('touchEnd');
      if ((await transform()).x <= zoom.x) throw new Error('drag did not pan');
      await viewer.getByText('Actual size').tap();
      await page.waitForFunction(() => new DOMMatrix(getComputedStyle(document.querySelector('dialog .drawing-surface')!).transform).a === 1);
      await viewer.getByLabel('Zoom in').tap();
      if ((await transform()).scale <= 1) throw new Error('zoom in did not enlarge');
      await viewer.getByLabel('Zoom out').tap();
      if ((await transform()).scale !== 1) throw new Error('zoom out did not restore size');
      await viewer.getByText('Fit').tap();
      if ((await transform()).scale !== fit.scale) throw new Error('fit did not restore scale');
      await viewer.getByLabel('Close preview').tap();
      await viewer.waitFor({ state: 'detached' });
    });
    const png = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jBuoAAAAASUVORK5CYII=';
    const heatmap = '<svg width="720" height="172" viewBox="0 0 720 172"><defs><mask id="chart-ink"><rect width="720" height="172" fill="var(--fg)"/></mask></defs><rect width="100" height="20" fill="var(--c1)"/><text fill="var(--surface)" mask="url(#chart-ink)" x="20" y="15">Heatmap cell</text><text fill="var(--muted)" x="10" y="46">Finished</text><circle id="good" cx="10" cy="60" r="4" fill="var(--success)"/><circle id="warn" cx="20" cy="60" r="4" fill="var(--warning)"/></svg>';
    const embedded = '<svg viewBox="0 0 100 20"><text x="0" y="15">Embedded SVG</text></svg>';
    const badSvg = '<svg><script>alert(1)</script><image href="/drawing-probe"/></svg>';
    gw.extraItems.set(imagesSession, [{
      type: 'assistant', model: 'demo', at_unix_ms: null,
      text: [
        'Raw heatmap:', heatmap, 'After the heatmap.',
        '',
        'Before <b>inline HTML</b> and **surrounding Markdown**.',
        '',
        `<img src="${png}" alt="Raw PNG">`,
        '',
        'PNG as Markdown:',
        `![Markdown PNG](${png})`,
        '',
        '```html', `<img src="${png}" alt="Fenced PNG">`, '```',
        '',
        `<img src="data:image/svg+xml,${encodeURIComponent(embedded)}" alt="Percent SVG">`,
        '',
        'Base64 image:',
        `![Base64 SVG](data:image/svg+xml;base64,${btoa(embedded)})`,
        '',
        `![Unsafe embedded SVG](data:image/svg+xml;base64,${btoa(badSvg)})`,
        '',
        `<img src="${png}" srcset="/drawing-probe 2x" alt="Unsafe srcset">`,
        '',
        '![Remote Markdown](/drawing-probe) and <img src="/drawing-probe">',
        '',
        '`<b>Literal HTML</b>`',
      ].join('\n'),
    }]);
    await scenario('rich: raw HTML, heatmap paint variables and safe inline data images', imagesConversation, async page => {
      const chart = page.locator('.drawing svg').filter({ hasText: 'Heatmap cell' });
      await chart.waitFor();
      await page.getByText('After the heatmap.', { exact: true }).waitFor();
      await page.locator('.drawing b', { hasText: 'inline HTML' }).waitFor();
      await page.locator('.tr-md strong', { hasText: 'surrounding Markdown' }).waitFor();
      const chartPaint = await chart.evaluate(svg => {
        const fill = (selector: string) => getComputedStyle(svg.querySelector(selector)!).fill;
        const cell = svg.querySelector('text')!;
        return { fills: [fill(':scope > rect'), fill('text'), fill('text:nth-of-type(2)'), fill('#good'), fill('#warn')],
          mask: getComputedStyle(cell).maskImage };
      });
      if (chartPaint.fills.some(fill => !fill.startsWith('rgb(') || fill === 'rgb(0, 0, 0)') || !chartPaint.mask.includes('#chart-ink'))
        throw new Error(`unresolved heatmap paint or fragment mask: ${JSON.stringify(chartPaint)}`);
      for (const alt of ['Raw PNG', 'Markdown PNG', 'Fenced PNG']) {
        const img = page.locator(`.drawing img[alt="${alt}"]`);
        await img.waitFor();
        await img.evaluate(node => (node as HTMLImageElement).decode());
      }
      await page.getByText('Embedded SVG', { exact: true }).first().waitFor();
      if (await page.locator('.drawing svg text', { hasText: 'Embedded SVG' }).count() !== 2) throw new Error('SVG data did not go through the drawing renderer');
      await page.locator('pre code', { hasText: 'Unsafe srcset' }).waitFor();
      await page.locator('code', { hasText: '<b>Literal HTML</b>' }).waitFor();
      if (await page.locator('.tr-md script, .tr-md img[srcset], .tr-md img[src="/drawing-probe"], .tr-md svg image').count())
        throw new Error('unsafe media survived');
      if (await page.evaluate(() => performance.getEntriesByType('resource').some(r => r.name.includes('drawing-probe'))))
        throw new Error('media requested an external resource');
    });
    const lines = [
      ':::cards', '::: card A: compute the auto IP directly', '**Local** routing', ':::',
      '::: card B: keep auto through validation', 'Use `auto` at first.', ':::', ':::',
      ':::tip Recommended', 'Keep existing settings.', ':::',
      '::::tabs', ':::tab Local', 'Local panel', ':::',
      ':::tab Remote', ':::details Connection details', 'See [example](https://example.org)',
      'Remote ![Remote preview](demo.png) **tail**', ':::', ':::', '::::',
      ':::columns', ':::column Before', 'Original', ':::', ':::column After', 'Updated', ':::', ':::',
      ':::steps', '- ✓ Read configuration', '- ✗ Retry', '- ○ Deploy', ':::',
      ':::stats', '- 40 → 20 · Requests', '- 2 ms · Latency', ':::',
      ':::tree', '- config/', '  - server.json', ':::',
      ':::warning <script>bad()</script>', '[blocked](javascript:alert)', ':::',
      '```md', ':::card Literal code', '```',
    ];
    const richText = lines.join('\n');
    const markdownImage = '![Remote preview](demo.png)';
    const markdownStart = richText.indexOf(markdownImage);
    gw.extraItems.set(imagesSession, [{
      type: 'assistant', text: richText, model: 'demo', at_unix_ms: null,
      previews: [{ line: lines.findIndex(line => line.includes(markdownImage)), start: markdownStart, end: markdownStart + markdownImage.length,
        alt: 'Remote preview', image: { blob: 'p-0123456789abcdef', mime: 'image/png', bytes: 0 } }],
    }]);
    await scenario('rich: phone cards, nested tabs, image folds and responsive layout', imagesConversation, async page => {
      const doc = page.locator('.tr-md').filter({ hasText: 'compute the auto IP' }).last();
      const cards = doc.locator('.tr-rich-card');
      await doc.locator('.reply-img').waitFor({ state: 'attached' });
      await cards.first().getByText('Local', { exact: true }).waitFor();
      await cards.first().locator('summary').tap();
      if (await cards.first().locator('strong').isVisible()) throw new Error('card stayed open');
      await cards.nth(1).locator('code').waitFor();
      await cards.first().locator('summary').tap();
      await doc.getByRole('tab', { name: 'Remote' }).tap();
      const fold = doc.locator('.tr-rich-fold');
      if (await fold.locator('strong').isVisible()) throw new Error('details started open');
      await fold.locator('summary').tap();
      await fold.locator('.reply-img img').waitFor();
      await fold.locator('strong').filter({ hasText: 'tail' }).waitFor();
      await doc.getByRole('tab', { name: 'Local' }).tap();
      if (await fold.isVisible()) throw new Error('inactive panel remained visible');
      await doc.getByRole('tab', { name: 'Remote' }).tap();
      await fold.locator('strong').waitFor();
      await doc.locator('.tr-rich-callout').first().scrollIntoViewIfNeeded();
      await page.screenshot({ path: join(OUT, 'rich-phone.png'), scale: 'css' });
      await doc.locator('.tr-rich-step[data-status="failed"]').filter({ hasText: 'Retry' }).waitFor();
      await doc.locator('.tr-rich-stat').filter({ hasText: 'Requests' }).waitFor();
      await doc.locator('.tr-rich-tree-list .tr-rich-tree-list').getByText('server.json').waitFor();
      await doc.locator('pre code').filter({ hasText: ':::card Literal code' }).waitFor();
      if (await doc.locator('script, a[href^="javascript:"]').count()) throw new Error('unsafe markup survived');
      if (await doc.evaluate(el => el.scrollWidth > el.clientWidth + 1)) throw new Error('phone overflow');
      const columns = doc.locator('.tr-rich-column');
      if (await columns.count() !== 2) throw new Error('missing columns');
      if (!await columns.evaluateAll(cols => cols[0]!.getBoundingClientRect().top < cols[1]!.getBoundingClientRect().top))
        throw new Error('phone columns did not stack');
      await doc.locator('.tr-rich-stats').scrollIntoViewIfNeeded();
      await page.screenshot({ path: join(OUT, 'rich-lists.png'), scale: 'css' });
      await page.setViewportSize({ width: 820, height: 900 });
      await page.waitForFunction(() => window.innerWidth >= 820);
      if (!await columns.evaluateAll(cols => cols[0]!.getBoundingClientRect().top === cols[1]!.getBoundingClientRect().top))
        throw new Error('wide columns did not share a row');
    });
    if (extraBeforeImages) gw.extraItems.set(imagesSession, extraBeforeImages);
    else gw.extraItems.delete(imagesSession);
  }
  gw.extraItems.set(imagesSession, [
    {
      type: 'assistant',
      text: [
        'Reply with a preview:',
        '',
        `<img src="${imagesRawPath}" alt="${imagesAlt}">`,
        '',
        'After the image: **adjacent bold** and a [link](https://example.invalid/x).',
        '',
        imagesInline,
        '',
        '```html',
        imagesCodeSample,
        '```',
      ].join('\n'),
      model: 'anthropic/claude-opus-4-5',
      at_unix_ms: null,
      previews: [{ line: 2, alt: imagesAlt, image: { blob: 'p-0123456789abcdef', mime: 'image/png', bytes: 0 } }],
    },
    {
      type: 'tool_call',
      call_id: 'img-out',
      name: 'write',
      intent: null,
      summary: 'write out://reply.md',
      args: JSON.stringify(imagesOutArgs, null, 2),
      args_value: imagesOutArgs,
      previews: [{ line: 2, start: imagesOutArgs.content.indexOf(outTag), end: imagesOutArgs.content.indexOf(outTag) + outTag.length,
        alt: imagesOutAlt, image: { blob: 'p-fedcba9876543210', mime: 'image/png', bytes: 0 } }],
    },
    { type: 'tool_result', call_id: 'img-out', name: 'write', text: 'Wrote out://reply.md', is_error: false, truncated: false },
  ]);
  try {
    await scenario('images: assistant and out:// reply previews in place, tap to zoom, Markdown and code untouched', imagesConversation, async (page) => {
      const answers = page.locator('.answer:has(.reply-img)');
      await answers.nth(1).waitFor();
      if ((await answers.count()) !== 2) throw new Error(`expected 2 answers with a preview, found ${await answers.count()}`);
      const answer = answers.nth(0);
      const out = answers.nth(1);
      const first = answer.locator('.reply-img');
      const second = out.locator('.reply-img');
      if ((await first.count()) !== 1 || (await second.count()) !== 1) throw new Error('each reply shows exactly one preview');
      await first.locator('button.img-thumb img').waitFor();
      await second.locator('button.img-thumb img').waitFor();
      await first.scrollIntoViewIfNeeded();

      // The preview stands where the line was: its alt is the caption, the raw tag is not shown, and
      // the Markdown around it is rendered.
      if ((await first.locator('.reply-alt').textContent()) !== imagesAlt) throw new Error('the caption is not the alt');
      if ((await page.getByText(imagesRawPath).count()) !== 0) throw new Error('the previewed <img> line is still shown as text');
      await answer.getByText('Reply with a preview:').waitFor();
      await answer.locator('strong', { hasText: 'adjacent bold' }).waitFor();
      if ((await answer.locator('a[href="https://example.invalid/x"]').count()) !== 1) throw new Error('the adjacent link is not rendered');
      const order = await answer.evaluate((node) =>
        ['Reply with a preview:', 'reply-img', 'adjacent bold', 'stays literal'].map((needle) => node.innerHTML.indexOf(needle)),
      );
      if (order.some((at) => at < 0) || order.some((at, i) => i > 0 && at < (order[i - 1] ?? 0))) {
        throw new Error(`the preview is not between the surrounding text: ${order.join(',')}`);
      }

      // Raw HTML stays escaped text: an inline tag and a code sample are literal, no <img> is parsed.
      await answer.getByText(imagesInline).waitFor();
      await answer.locator('pre code', { hasText: imagesCodeSample }).waitFor();
      if ((await answer.locator('.tr-md img:not(.reply-img img)').count()) !== 0) throw new Error('unresolved raw HTML was parsed into an <img>');

      // The out:// reply: one answer, its image in place between its Markdown lines.
      await out.getByText('Out reply start').waitFor();
      await out.locator('.drawing figcaption', { hasText: 'Out figure caption' }).waitFor();
      await out.locator('strong', { hasText: 'tail' }).waitFor();
      if ((await second.locator('.reply-alt').textContent()) !== imagesOutAlt) throw new Error('the out:// caption is not its alt');
      if ((await page.getByText('out/shot.png').count()) !== 0) throw new Error('the out:// <img> line is still shown as text');

      // Fits the phone: nothing overflows the viewport, the long caption wraps.
      for (const figure of [first, second]) {
        const box = await figure.boundingBox();
        const width = page.viewportSize()?.width ?? 390;
        if (box === null || box.x < 0 || box.x + box.width > width + 0.5) throw new Error(`a preview overflows the viewport: ${JSON.stringify(box)}`);
      }
      const caption = first.locator('.reply-alt');
      if ((await caption.getAttribute('aria-expanded')) !== 'false') throw new Error('the caption starts expanded');
      await caption.click();
      if ((await caption.getAttribute('aria-expanded')) !== 'true') throw new Error('a tap does not open the caption');
      await page.screenshot({ path: join(OUT, 'reply-image-preview.png') });

      // Tap to zoom, then back.
      await first.locator('button.img-thumb').click();
      const viewer = page.locator('.img-viewer');
      await viewer.locator('img').waitFor();
      if ((await viewer.locator('img').getAttribute('alt')) !== imagesAlt) throw new Error('the viewer image lacks the alt');
      await page.screenshot({ path: join(OUT, 'reply-image-zoom.png') });
      await viewer.getByRole('button', { name: 'Close' }).click();
      await viewer.waitFor({ state: 'detached' });
    });

    if (only === null || only === 'images:') {
      const outside = '../../mockups/backup&activity.png';
      const blob = 'x-07123456789abcde';
      const ref = { blob, mime: 'image/png', bytes: 5 * 1024 * 1024 };
      const markdown = `![External Markdown](${outside})`;
      const html = `<img src="${outside}" alt="External HTML">`;
      const unverified = '![Unverified image](../../mockups/unknown.png)';
      const local = '![Local image](activity.png)';
      const text = [
        `Keep **before** ${markdown} and **after**.`,
        '',
        '```html', `<figure>${html}<figcaption>HTML figure caption</figcaption></figure>`, '```',
        '',
        unverified,
        '',
        local,
      ].join('\n');
      const range = (syntax: string) => {
        const start = text.indexOf(syntax);
        return { line: text.slice(0, start).split('\n').length - 1, start, end: start + syntax.length };
      };
      const localBlob = 'p-bbbbaaaa11112222';
      gw.extraItems.set(imagesSession, [{
        type: 'assistant', text, model: null, at_unix_ms: null,
        previews: [
          { ...range(markdown), alt: 'External Markdown', image: ref, outside },
          { ...range(html), alt: 'External HTML', image: ref, outside },
          { ...range(unverified), alt: 'Unverified image', image: { ...ref, bytes: 0 } },
          { ...range(local), alt: 'Local image', image: { ...ref, blob: localBlob, bytes: 0 } },
        ],
      }]);
      for (const control of [true, false]) {
        const previousPermissions = gw.permissions;
        const requestStart = gw.blobRequests.length;
        // The conversation also contains regular user and tool attachments.
        const requests = () => gw.blobRequests.slice(requestStart)
          .map(op => op.blob)
          .filter(id => id !== fixtures.IMAGE_BLOB && id !== fixtures.TOOL_IMAGE_BLOB);
        gw.permissions = { control, manage: control };
        try {
          await scenario(`images: ${control ? 'outside images require per-preview consent' : 'view-only devices cannot show outside images'}`, imagesConversation, async page => {
            const localImage = page.locator('.reply-img img[alt="Local image"]');
            await localImage.waitFor();
            const preview = (alt: string) => page.locator('.reply-img').filter({ has: page.locator('.reply-alt', { hasText: alt }) });
            const md = preview('External Markdown');
            const drawing = page.locator('.answer').filter({ has: md }).locator('.drawing');
            const inDrawing = preview('External HTML');
            const unknown = preview('Unverified image');
            const show = (figure: typeof md) => figure.getByRole('button', { name: 'Show image', exact: true });
            await md.getByText(outside, { exact: true }).waitFor();
            await inDrawing.getByText(outside, { exact: true }).waitFor();
            await unknown.getByText('This image cannot be verified.').waitFor();
            if (!await show(unknown).isDisabled()) throw new Error('an x- reference without its warning path was enabled');
            const hidden = async () => {
              if (await md.locator('img').count() || await drawing.locator('img').count() || await unknown.locator('img').count()) {
                throw new Error('an outside image opened without its own consent');
              }
              if (requests().join(',') !== localBlob) throw new Error(`unexpected image requests before consent: ${requests().join(',')}`);
            };
            await hidden();
            if (!control) {
              for (const figure of [md, inDrawing]) {
                await figure.getByText('Showing this image requires Control permission.').waitFor();
                if (!await show(figure).isDisabled()) throw new Error('view-only device can consent');
              }
              return;
            }

            await page.setViewportSize({ width: 320, height: 720 });
            await md.evaluate(el => el.scrollIntoView({ behavior: 'instant', block: 'center' }));
            await page.screenshot({ path: join(OUT, 'reply-image-outside-warning.png'), scale: 'css' });
            await drawing.getByRole('button', { name: 'Enlarge preview' }).click();
            const drawingViewer = page.getByRole('dialog', { name: 'Drawing preview' });
            await drawingViewer.waitFor();
            if (await drawingViewer.locator('img').count() || await drawingViewer.getByRole('button', { name: 'Show image' }).count()) {
              throw new Error('the drawing used the outside image in its preview');
            }
            await drawingViewer.getByRole('button', { name: 'Close preview' }).click();
            await hidden();

            await show(md).click();
            const image = md.locator('img[alt="External Markdown"]');
            await image.waitFor();
            await image.evaluate(node => (node as HTMLImageElement).decode());
            if (requests().join(',') !== `${localBlob},show-${blob}`) throw new Error(`unexpected image requests after consent: ${requests().join(',')}`);
            if (!await show(inDrawing).isVisible() || await drawing.locator('img').count()) throw new Error('consent leaked into the HTML drawing');
            const order = await md.locator('xpath=ancestor::p').evaluate(node =>
              ['<strong>before</strong>', 'reply-img', '<strong>after</strong>'].map(part => node.innerHTML.indexOf(part)));
            if (order[0]! < 0 || order[0]! >= order[1]! || order[1]! >= order[2]!) throw new Error('the inline image lost its surrounding Markdown');
            await md.getByRole('button', { name: /Open image: External Markdown/ }).click();
            const viewer = page.getByRole('dialog', { name: 'Image', exact: true });
            await viewer.getByRole('img', { name: 'External Markdown' }).waitFor();
            await viewer.getByRole('button', { name: 'Close' }).click();

            await drawing.getByRole('button', { name: 'Source', exact: true }).click();
            if ((await drawing.locator('pre code').textContent()) !== `<figure>${html}<figcaption>HTML figure caption</figcaption></figure>`) {
              throw new Error('source view did not preserve the original image syntax');
            }
            await drawing.getByRole('button', { name: 'Preview', exact: true }).click();
            await show(inDrawing).click();
            await inDrawing.locator('img[alt="External HTML"]').waitFor();
          });
        } finally {
          gw.permissions = previousPermissions;
        }
      }
    }
  } finally {
    if (extraBeforeImages === undefined) gw.extraItems.delete(imagesSession);
    else gw.extraItems.set(imagesSession, extraBeforeImages);
  }

  await scenario('tree: a legacy gateway keeps Go here on the tree', treeConversation, async (page) => {
    gw.treeListing = (op) => {
      treeRequests.push(op);
      return fixtures.tree(gw.t0, op.session, op.filter, op.cursor ?? null, op.limit);
    };
    try {
      await page.getByRole('button', { name: 'Session actions' }).click();
      await page.getByRole('button', { name: /Session tree/ }).click();
      await page.getByRole('button', { name: 'You: Start with the wire types', exact: true }).click();
      await page.getByRole('button', { name: /Go here/ }).click();
      await page.locator('.sheet').waitFor({ state: 'detached' });
      await page.getByRole('list', { name: 'Session entries' }).waitFor();
      if (treeRequests.at(-1)?.at_leaf !== undefined) throw new Error('sent at_leaf without tree_nav');
      if (await page.getByRole('button', { name: 'Load earlier entries' }).count() !== 0) throw new Error('legacy tree advertised backwards paging');
    } finally {
      gw.treeListing = null;
    }
  });

  await scenario('tree: a transcript reset replaces earlier pages and returns to the bottom', treeConversation, async (page) => {
    const older = gw.extraItems.get(treeSession);
    const history = (branch: string): api.Item[] => Array.from({ length: 140 }, (_, i) => ({
      type: 'user', text: `${branch} turn ${i}`, from_agent: false, at_unix_ms: null,
    }));
    try {
      gw.extraItems.set(treeSession, history('Old'));
      gw.changed('transcript');
      const earlier = page.getByRole('button', { name: 'Load earlier messages' });
      await earlier.click();
      const first = page.getByText('Old turn 0', { exact: true });
      await first.scrollIntoViewIfNeeded();
      gw.extraItems.set(treeSession, history('New'));
      gw.changed('transcript');
      await earlier.waitFor();
      await first.waitFor({ state: 'detached' });
      await page.getByText('New turn 139', { exact: true }).waitFor();
      await page.waitForFunction(() => {
        const scroller = document.querySelector('.chat-content');
        return scroller !== null && scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 4;
      });
    } finally {
      if (older === undefined) gw.extraItems.delete(treeSession);
      else gw.extraItems.set(treeSession, older);
    }
  });

  for (const from of ['entry', 'conversation', 'failed start'] as const) {
    await scenario(`tree: fork from ${from}`, treeConversation, async (page) => {
      const forkId = `${treeSession}-${from === 'entry' ? 'fork' : 'copy'}`;
      gw.forkResumeFailure = from === 'failed start' ? 'omp could not start on the fixture' : null;
      try {
        await page.getByLabel('Message').waitFor();
        await page.getByRole('button', { name: 'Session actions' }).click();
        if (from === 'entry') {
          await page.getByRole('button', { name: /Session tree/ }).click();
          await page.getByRole('button', { name: 'You: Start with the wire types', exact: true }).click();
          await page.getByRole('button', { name: /Fork here/ }).click();
        } else {
          await page.getByRole('button', { name: /Fork session/ }).click();
          await page.getByRole('button', { name: 'Fork', exact: true }).click();
        }
        await page.getByRole('button', { name: 'Starting the fork…', exact: true }).waitFor();
        await page.getByRole('heading', { name: `${treeTitle} (fork)`, exact: true }).waitFor();
        if (from === 'failed start') {
          await page.getByText(/Start the fork failed: omp could not start on the fixture/).waitFor();
          await page.getByRole('button', { name: 'Resume', exact: true }).waitFor();
        } else {
          await page.getByLabel('Message').waitFor();
        }
        const screen = await page.evaluate(() => history.state.stack.at(-1) as { session: string; liveKey: string | null });
        const liveKey = from === 'failed start' ? null : `tmux:8:omp-deck:${forkId}`;
        if (screen.session !== forkId || screen.liveKey !== liveKey) throw new Error(`opened the wrong fork: ${JSON.stringify(screen)}`);
      } finally {
        gw.forkResumeFailure = null;
        gw.forks.delete(forkId);
      }
    });
  }

  await scenario('bookmark a session: it leads its project, removing it restores the order', 'route=sessions', async (page) => {
    const project = page.locator('section.project').filter({ hasText: 'Theme mockups round 3' }).first();
    const titles = (): Promise<string[]> => project.locator('.session b').evaluateAll((rows) => rows.map((b) => b.textContent ?? ''));
    await project.getByText('Theme mockups round 3', { exact: true }).waitFor();
    if ((await titles())[0] === 'Theme mockups round 3') throw new Error('leads its project before the bookmark');
    if ((await project.locator('.bookmark-mark').count()) !== 0) throw new Error('bookmarked before it was set');
    await project.getByRole('button', { name: 'Actions for Theme mockups round 3' }).click();
    await page.getByRole('button', { name: /^Bookmark\b/ }).click();
    await project.locator('.session').first().locator('.bookmark-mark').waitFor();
    if ((await titles())[0] !== 'Theme mockups round 3') throw new Error(`not leading its project: ${(await titles()).join(' | ')}`);
    await page.screenshot({ path: join(OUT, 'bookmarks-sessions.png') });

    await project.getByRole('button', { name: 'Actions for Theme mockups round 3' }).click();
    await page.getByRole('button', { name: /^Remove bookmark\b/ }).waitFor();
    await page.screenshot({ path: join(OUT, 'bookmarks-actions.png') });
    await page.getByRole('button', { name: /^Remove bookmark\b/ }).click();
    await project.locator('.bookmark-mark').first().waitFor({ state: 'detached' });
    if ((await titles())[0] === 'Theme mockups round 3') throw new Error('still leads its project after the removal');
  });

  await scenario('session manager: bookmark from the detail sheet, Bookmarked filter', 'route=manager', async (page) => {
    const cards = page.locator('.inv-card');
    await cards.first().waitFor();
    const all = await cards.count();
    await cards.filter({ hasText: 'Theme mockups round 3' }).locator('.inv-title').click();
    await page.getByRole('button', { name: 'Actions…' }).click();
    await page.getByRole('button', { name: /^Bookmark\b/ }).click();
    await page.getByRole('button', { name: 'Bookmarked' }).click();
    await cards.filter({ hasText: 'Theme mockups round 3' }).locator('.bookmark-mark').waitFor();
    const shown = await cards.count();
    if (shown !== 1 || all <= 1) throw new Error(`Bookmarked filter shows ${shown} of ${all}`);
    await page.screenshot({ path: join(OUT, 'bookmarks-manager.png') });
  });

  // -- desktop draft recovery (feature editor_draft): `bun run e2e --draft` runs only these --
  const draftSession = 's-idle';
  const draftTitle = 'Refactor tmux launcher';
  const draftConversation = `route=conversation&session=${draftSession}&title=${encodeURIComponent(draftTitle)}`;
  const copyIcon = (page: Page) => page.locator('.compose-tools button[aria-label="Copy desktop draft"]');
  const copyOffer = (page: Page) => page.locator('.draft-offer button', { hasText: 'Copy desktop draft' });
  await scenario('draft: unselected notes, plan feedback and live search retain their targets', draftConversation, async page => {
    await page.getByLabel('Message').waitFor();
    const present = (request: api.UiRequestView) => {
      gw.pendingUi.set(draftSession, request);
      gw.changed('live');
    };
    const card = page.locator('.ui-card');
    const base = fixtures.UI_REQUESTS.select;
    try {
      present({ ...base, request: 'u-101', kind: 'form', title: 'Choose deployment', options: [], extension: { kind: 'rich_form' },
        form: { sections: [{ title: [], blocks: [{ kind: 'field', index: 0 }] }], fields: [{
          kind: 'choice', name: 'target', question: 'Deploy where?', label: [], multi: false, select: false, other: false, required: true,
          options: ['Local', 'Production'].map((text, i) => ({ label: [{ text, style: null }], checked: i === 0, disabled: false })),
        }] } });
      await card.getByText('Option notes (selected or not)').click();
      await card.getByPlaceholder('Add a note').last().fill('Not before review');
      await page.screenshot({ path: join(OUT, 'form-note.png') });
      await card.getByRole('button', { name: /Submit/ }).click();
      await card.waitFor({ state: 'detached' });
      const form = gw.lastUiAnswer;
      if (form?.type !== 'rich_form' || form.notes[0]?.option !== 1 || form.notes[0]?.text !== 'Not before review') throw new Error('unselected note lost');
      present({ ...base, request: 'u-102', title: 'Review plan', extension: { kind: 'plan', revision: 7, refine: 1 },
        options: ['Approve', 'Refine'].map(label => ({ label, description: null })) });
      await card.getByRole('radio', { name: 'Refine' }).tap();
      await card.getByLabel('Plan feedback').fill('Test rollback first');
      await page.screenshot({ path: join(OUT, 'plan-review.png') });
      await card.getByRole('button', { name: /Choose/ }).click();
      await card.waitFor({ state: 'detached' });
      const plan = gw.lastUiAnswer;
      if (plan?.type !== 'plan' || plan.feedback !== 'Test rollback first' || plan.revision !== 7) throw new Error('plan feedback lost');
      present({ ...base, request: 'u-103', title: 'Pick branch', options: [], extension: { kind: 'search', query: '', revision: 1, more: false, error: null, placeholder: 'Branch', loading: false } });
      await card.getByLabel('Search options').fill('release');
      await card.getByRole('radio', { name: 'Match release' }).tap();
      await card.getByRole('button', { name: /Choose/ }).click();
      await card.waitFor({ state: 'detached' });
      const choice = gw.lastUiAnswer;
      if (choice?.type !== 'search_choice' || choice.revision !== 2 || choice.index !== 0) throw new Error('wrong search page');
    } finally {
      gw.pendingUi.set(draftSession, null);
      gw.activity.set(draftSession, 'idle');
    }
  });
  if (!group || group === 'audio') {
    const peer = await browser.newPage();
    const received: string[] = [];
    let answer = '';
    let muted = false;
    gw.audio = async signal => {
      received.push(signal.action);
      const call = 'test-voice';
      if (signal.action === 'poll') {
        if (!signal.call) return { type: 'live_audio', action: 'offer', call, data: '' };
        if (answer) {
          const data = answer;
          answer = '';
          return { type: 'live_audio', action: 'answer', call, data };
        }
        if (muted) {
          muted = false;
          return { type: 'live_audio', action: 'mute', call, data: 'true' };
        }
      }
      if (signal.action === 'offer') {
        answer = await peer.evaluate(async sdp => {
          const pc = new RTCPeerConnection();
          await pc.setRemoteDescription({ type: 'offer', sdp });
          await pc.setLocalDescription(await pc.createAnswer());
          if (pc.iceGatheringState !== 'complete') await new Promise<void>(resolve => {
            pc.onicegatheringstatechange = () => { if (pc.iceGatheringState === 'complete') resolve(); };
          });
          return pc.localDescription!.sdp;
        }, signal.data);
      }
      return { type: 'unit' };
    };
    await scenario('audio: single-call consent, real WebRTC answer, mute and stop', draftConversation, async (page, context) => {
      await context.grantPermissions(['microphone']);
      const button = page.getByRole('button', { name: 'Phone audio for /live' });
      await button.tap();
      const allow = page.getByRole('button', { name: 'Allow one call' });
      await allow.waitFor();
      if (received.length) throw new Error('voice started without consent');
      await page.screenshot({ path: join(OUT, 'voice-permission.png') });
      await allow.tap();
      await page.getByText('Mic on · Stop').waitFor();
      muted = true;
      await page.getByText('Muted · Stop').tap();
      await button.waitFor();
      await page.waitForTimeout(400);
      if (!received.includes('answer') || !received.includes('mute') || received.at(-1) !== 'stop') throw new Error(`unexpected voice lifecycle: ${received}`);
    });
    gw.audio = null;
    await peer.close();
  }
  const resetDraftGateway = (): void => {
    gw.editorDraft = true;
    gw.editorDrafts.clear();
    gw.editorDraftAsks = 0;
    gw.editorDraftHold = null;
    gw.awaitingConfirm.clear();
    gw.confirmAnswers.length = 0;
    gw.liveOverrides.delete(draftSession);
    gw.activity.set('s-convo', 'busy');
    gw.changed('live');
  };

  await scenario('draft: after Interrupt the copy is offered, exact, merged and non-destructive', 'route=conversation&session=s-convo&title=Ship%20mobile%20relay', async (page) => {
    resetDraftGateway();
    try {
      const desktop = 'Review this\n  and that';
      gw.editorDrafts.set('s-convo', { text: desktop, images: 1 });
      const message = page.getByLabel('Message');
      await message.waitFor();
      // Busy: the copy is shown but not available, and nothing has been asked.
      await copyIcon(page).waitFor();
      if (!(await copyIcon(page).isDisabled())) throw new Error('the copy is available while omp is working');
      await message.fill('phone draft');
      await page.locator('.composer input[type=file]:not([capture])').setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.alloc(2_000, 'omp ') });
      await page.locator('.attach-chip.done').waitFor();
      await page.screenshot({ path: join(OUT, 'draft-1-busy.png') });

      await page.getByRole('button', { name: 'Interrupt', exact: true }).click();
      await page.locator('.draft-offer').getByText(/Interrupted\. omp may have put your message back/).waitFor();
      await page.screenshot({ path: join(OUT, 'draft-2-offer-after-interrupt.png') });
      // Interrupting alone never exposes or asks for the desktop text.
      const beforeCopy = gw.editorDraftAsks;
      if (beforeCopy !== 0) throw new Error('the draft was requested without a tap');
      if ((await message.inputValue()) !== 'phone draft') throw new Error('the composer changed without a tap');

      await copyOffer(page).click();
      await page.locator('.draft-note.warn').getByText(/Copied the desktop draft \(22 characters\)/).waitFor();
      const note = await page.locator('.draft-note').innerText();
      if (!/1 image stays on the desktop/.test(note) || !/confirm clearing it/.test(note)) throw new Error(`images not explained: ${note}`);
      const merged = await message.inputValue();
      if (merged !== `${desktop}\n\nphone draft`) throw new Error(`merged composer: ${JSON.stringify(merged)}`);
      await page.locator('.attach-chip.done').waitFor();
      const held = gw.editorDrafts.get('s-convo');
      if (held?.text !== desktop || held.images !== 1) throw new Error('the desktop draft was changed');
      await page.screenshot({ path: join(OUT, 'draft-3-copied.png') });

      // Tapping again never doubles the text.
      await copyIcon(page).click();
      await page.locator('.draft-note').getByText(/already in your message/).waitFor();
      if ((await message.inputValue()) !== merged) throw new Error('a second copy changed the composer');

      // Reopened later (still idle) it is available on demand, and still does not double.
      await page.getByRole('button', { name: 'Back', exact: true }).click();
      await openSession(page, 'Ship mobile relay');
      await copyIcon(page).click();
      await page.locator('.draft-note').getByText(/already in your message/).waitFor();
      if ((await page.getByLabel('Message').inputValue()) !== merged) throw new Error('the reopened composer lost the copy');
      if (gw.editorDraftAsks !== 3) throw new Error(`expected 3 explicit copies, saw ${gw.editorDraftAsks}`);
    } finally {
      resetDraftGateway();
    }
  });

  await scenario('draft: a duplicate tap is fenced and a copy finished after leaving still lands', draftConversation, async (page) => {
    resetDraftGateway();
    const held = Promise.withResolvers<void>();
    try {
      gw.editorDrafts.set(draftSession, { text: 'Late text', images: 0 });
      gw.editorDraftHold = held.promise;
      await page.getByLabel('Message').waitFor();
      await copyIcon(page).click();
      if (!(await copyIcon(page).isDisabled())) throw new Error('the copy can be tapped again while it runs');
      await page.getByRole('button', { name: 'Back', exact: true }).click();
      held.resolve();
      await page.getByText(/Copied the desktop draft \(9 characters\)/).waitFor();
      if (gw.editorDraftAsks !== 1) throw new Error(`asked ${gw.editorDraftAsks} times`);
      await openSession(page, draftTitle);
      const value = await page.getByLabel('Message').inputValue();
      if (value !== 'Late text') throw new Error(`reopened composer: ${JSON.stringify(value)}`);
    } finally {
      held.resolve();
      resetDraftGateway();
    }
  });

  await scenario('draft: an answer for a session replaced meanwhile is dropped', draftConversation, async (page) => {
    resetDraftGateway();
    const held = Promise.withResolvers<void>();
    try {
      const original = gw.liveSessions().find((entry) => entry.session === draftSession);
      if (original === undefined) throw new Error('missing live session');
      gw.editorDrafts.set(draftSession, { text: 'Old controller text', images: 0 });
      gw.editorDraftHold = held.promise;
      await page.getByLabel('Message').waitFor();
      await copyIcon(page).click();
      gw.liveOverrides.set(draftSession, { ...original, live: { ...original.live, generation: original.live.generation + 1 } });
      gw.changed('live');
      await page.waitForFunction(() => document.querySelector('.compose-tools button[aria-label="Copy desktop draft"]:not([disabled])') !== null);
      held.resolve();
      await page.waitForTimeout(300);
      if ((await page.getByLabel('Message').inputValue()) !== '') throw new Error('a stale answer reached the new controller’s composer');
      if ((await page.getByText(/Copied the desktop draft/).count()) !== 0) throw new Error('a stale copy was announced');
    } finally {
      held.resolve();
      resetDraftGateway();
    }
  });

  await scenario('draft: Terminal copies into the session message and opens it', 'route=terminal&live=tmux%3A8%3Aomp-deck%3Aomp-3c4d&title=Refactor%20tmux%20launcher', async (page) => {
    resetDraftGateway();
    try {
      gw.editorDrafts.set(draftSession, { text: 'From the terminal\nsecond line', images: 2 });
      await page.getByRole('button', { name: /Observe/ }).click();
      await page.locator('button.option', { hasText: 'Type into the session' }).click();
      const esc = page.locator('.keys button', { hasText: 'Esc' });
      await page.waitForFunction(() => !(document.querySelector('.keys button') as HTMLButtonElement | null)?.disabled);
      // Visible before any interrupt (on demand), but nothing is asked until the tap.
      await page.locator('.keys button[aria-label="Copy desktop draft"]').waitFor();
      if (gw.editorDraftAsks !== 0) throw new Error('asked without a tap');
      await esc.click();
      await page.locator('.draft-offer').getByText(/Interrupted\./).waitFor();
      await page.screenshot({ path: join(OUT, 'draft-4-terminal-offer.png') });
      await copyOffer(page).click();
      await page.locator('.draft-note.warn').getByText(/2 images stay on the desktop/).waitFor();
      await page.screenshot({ path: join(OUT, 'draft-5-terminal-copied.png') });
      await page.getByRole('button', { name: 'Open message', exact: true }).click();
      await page.locator('.composer').waitFor();
      const value = await page.getByLabel('Message').inputValue();
      if (value !== 'From the terminal\nsecond line') throw new Error(`composer after the terminal copy: ${JSON.stringify(value)}`);
    } finally {
      resetDraftGateway();
    }
  });

  for (const [why, hash, enabled] of [
    ['a desktop that does not list editor_draft', draftConversation, false],
    ['an older desktop without slice 4', `${draftConversation}&gw=v1`, true],
  ] as const) {
    gw.editorDraft = enabled;
    await scenario(`draft: ${why} shows no copy control`, hash, async (page) => {
      await page.getByLabel('Message').waitFor();
      await page.waitForTimeout(300);
      if ((await page.locator('button[aria-label="Copy desktop draft"]').count()) !== 0) throw new Error('the copy control is shown');
      // A same-document hash change would keep the loaded app: load the terminal route afresh.
      await page.goto(smoke.url(`route=terminal&live=tmux%3A8%3Aomp-deck%3Aomp-3c4d&title=Refactor${hash.includes('gw=v1') ? '&gw=v1' : ''}`));
      await page.reload();
      await page.locator('.keys').waitFor();
      if ((await page.locator('button[aria-label="Copy desktop draft"]').count()) !== 0) throw new Error('the terminal shows the copy control');
      await page.screenshot({ path: join(OUT, `draft-6-hidden-${enabled ? 'v1' : 'no-feature'}.png`) });
    });
    resetDraftGateway();
  }

  for (const [button, proceed] of [['Keep draft', false], ['Clear and run', true]] as const) {
    await scenario(`draft: the clear-draft confirmation ${button === 'Keep draft' ? 'keeps' : 'clears'} on an explicit choice`, draftConversation, async (page) => {
      resetDraftGateway();
      try {
        gw.awaitingConfirm.set(draftSession, { request: 77, seq: 3, label: 'Compact', delivery: { state: 'awaiting_confirm', draft: 'Unsent line one\nline two' } });
        gw.changed('live');
        const card = page.locator('section.approval');
        await card.waitFor();
        const text = await card.innerText();
        for (const part of ['CLEAR YOUR UNSENT MESSAGE?', 'including any attachments', 'Compact', 'Unsent line one']) {
          if (!text.includes(part)) throw new Error(`confirmation lacks ${JSON.stringify(part)}: ${text}`);
        }
        if (/Approve|Deny/.test(text)) throw new Error('the generic approval wording is still shown');
        await card.getByRole('button', { name: 'Clear and run', exact: true }).waitFor();
        await page.screenshot({ path: join(OUT, 'draft-7-clear-confirmation.png') });
        await card.getByRole('button', { name: button, exact: true }).click();
        await card.waitFor({ state: 'detached' });
        if (JSON.stringify(gw.confirmAnswers) !== JSON.stringify([{ request: 77, proceed }])) throw new Error(`answers: ${JSON.stringify(gw.confirmAnswers)}`);
      } finally {
        resetDraftGateway();
      }
    });
  }

  await scenario('send a prompt and see the reply', 'route=sessions', async (page) => {
    await openSession(page, 'Refactor tmux launcher');
    await page.getByLabel('Message').fill('Please split launch.rs');
    await page.locator('.composer button.send').click();
    await page.getByText('Please split launch.rs').first().waitFor();
    await page.getByText('Starting with the files you mentioned.').first().waitFor();
  });

  await scenario('answer a pending confirmation', 'route=conversation&session=s-ui-confirm&title=Clean%20old%20worktrees', async (page) => {
    const card = page.locator('.ui-card');
    await card.first().waitFor();
    await card.getByRole('button', { name: '✓ Yes' }).click();
    await card.first().waitFor({ state: 'detached' });
  });

  await scenario('download: transcript image and HTML export', 'route=conversation&session=s-convo&title=Ship%20mobile%20relay', async (page) => {
    // The transcript image is pulled chunk by chunk and shown as a thumbnail.
    await page.locator('button.img-thumb img').first().waitFor();
    await page.getByRole('button', { name: 'Back', exact: true }).click();
    await openSession(page, 'Refactor tmux launcher');
    await page.getByRole('button', { name: 'Session actions' }).click();
    const [file] = await Promise.all([page.waitForEvent('download'), page.getByText('Export as HTML').click()]);
    if (!file.suggestedFilename().endsWith('.html')) throw new Error(`export saved as ${file.suggestedFilename()}`);
    const path = await file.path();
    const html = await Bun.file(path).text();
    if (!html.includes('<html')) throw new Error('the export is not HTML');
  });

  await scenario('attachments: show remaining capacity without clipping the error', 'route=conversation&session=s-idle', async page => {
    await page.setViewportSize({ width: 320, height: 720 });
    const message = 'Attachment storage: 8.00 MiB needed, 2.50 MiB remaining of 5120.00 MiB. On desktop, open Mobile access → Attachment storage.';
    gw.uploadFailure = message;
    try {
      await page.locator('.composer input[type=file]:not([capture])').setInputFiles({
        name: 'screenshot.png', mimeType: 'image/png', buffer: Buffer.alloc(100),
      });
      const error = page.locator('.attach-chip.error small', { hasText: message });
      await error.waitFor();
      if (await error.evaluate(el => el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight))
        throw new Error('attachment quota guidance clipped');
      await page.screenshot({ path: join(OUT, 'attachment-quota.png'), scale: 'css' });
      await page.getByLabel('Remove screenshot.png').tap();
      await error.waitFor({ state: 'detached' });
    } finally {
      gw.uploadFailure = null;
    }
  });
  await scenario('attachments: attach a file and send it', 'route=conversation&session=s-idle&title=Refactor%20tmux%20launcher', async (page) => {
    await page.locator('.composer input[type=file]:not([capture])').setInputFiles({
      name: 'notes.txt',
      mimeType: 'text/plain',
      buffer: Buffer.alloc(700_000, 'omp '),
    });
    await page.locator('.attach-chip.done').waitFor();
    await page.getByLabel('Message').fill('Read the notes');
    await page.locator('.composer button.send').click();
    await page.getByText('I can see notes.txt').first().waitFor();
  });

  for (const section of ['backup', 'sync'] as const) {
    await scenario(`${section}: destination switches reset selection and fence old replies`, `route=settings&section=${section}`, async (page) => {
      const gw = smoke.gateway;
      const reply = (marker: string): api.Resp => section === 'backup'
        ? { type: 'backup_list', hosts: [{ host: marker, backups: [{ id: marker, name: marker, size: 1, created_unix_ms: gw.t0 }] }], truncated: false }
        : { type: 'sync_backups', backups: [{ ...fixtures.syncBackups(gw.t0, null)[0]!, id: marker, name: marker, host: marker }], truncated: false };
      const reload = page.getByRole('button', { name: section === 'backup' ? 'Reload versions' : 'Reload backups', exact: true });
      await page.locator('.version .check').first().click();
      await page.locator('.select-bar').waitFor();
      const held = Promise.withResolvers<api.Resp>();
      const pending = Promise.withResolvers<void>();
      gw.backupListing = () => {
        pending.resolve();
        return held.promise;
      };
      await reload.click();
      const timer = setTimeout(() => pending.reject(new Error('old listing was not requested')), TIMEOUT);
      try {
        await pending.promise;
      } finally {
        clearTimeout(timer);
      }
      try {
        for (const [index, destination] of [
          { kind: 'sftp', label: 'sftp://first.example' },
          { kind: 'sftp', label: 'sftp://second.example' },
        ].entries()) {
          const marker = `destination-version-${index}`;
          gw.backupListing = () => reply(marker);
          gw.backupDestination = destination as api.BackupDestinationView;
          // Do not change timestamps: kind/label alone must cause a fresh listing.
          gw.changed('backup');
          await page.getByRole('button', { name: `Select ${marker}`, exact: true }).waitFor();
          if (await page.locator('.select-bar').count() !== 0) throw new Error('selection survived a destination switch');
          if (index === 0) {
            held.resolve(reply('stale-version'));
            await page.waitForTimeout(250);
            if (await page.getByRole('button', { name: 'Select stale-version', exact: true }).count() !== 0) throw new Error('old response replaced destination listing');
          }
          await page.getByRole('button', { name: `Select ${marker}`, exact: true }).click();
          await page.locator('.select-bar').waitFor();
        }
      } finally {
        gw.backupListing = null;
        gw.backupDestination = { kind: 'drive', label: 'Google Drive' };
        gw.changed('backup');
      }
    });
  }

  await scenario('terminal input reaches the desktop and echoes', 'route=terminal&live=tmux%3A8%3Aomp-deck%3Aomp-3c4d&title=Refactor%20tmux%20launcher', async (page) => {
    await page.getByRole('button', { name: /Observe/ }).click();
    await page.locator('button.option', { hasText: 'Type into the session' }).click();
    const input = page.locator('form.term-input input');
    await input.fill('git status');
    await input.press('Enter');
    const deadline = Date.now() + TIMEOUT;
    while (!smoke.gateway.terminalInput.includes('git status\r')) {
      if (Date.now() > deadline) throw new Error(`the desktop got ${JSON.stringify(smoke.gateway.terminalInput)}`);
      await page.waitForTimeout(100);
    }
    await page.locator('.term').getByText('omp is thinking').first().waitFor();
  });

  await scenario(
    'an older desktop without service workers shows the update hint',
    'route=settings&section=usage&gw=v1',
    async (page) => {
      await page.locator('.needs-s4').first().waitFor();
    },
    true,
  );
} finally {
  await browser.close();
  await smoke.stop();
}

if (failures.length > 0) {
  console.error(`${failures.length} e2e scenario(s) failed`);
  process.exit(1);
}
console.log('e2e: all scenarios passed');
