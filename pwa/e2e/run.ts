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
const group = ['work', 'review', 'tree', 'draft', 'images', 'agents', 'team', 'recovery', 'inbox', 'quick', 'rich', 'speakers', 'attachments', 'pairing', 'audio', 'focus', 'settings', 'admin', 'push', 'backup', 'sync', 'terminal'].find((name) => process.argv.includes(`--${name}`));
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

  await scenario('draft: busy chat keeps progress beside the model and Steer above the keyboard', 'route=conversation&session=s-convo&theme=vector-amoled', async page => {
    await page.setViewportSize({ width: 320, height: 387 });
    await page.getByLabel('Message', { exact: true }).fill('Steer this turn.\n'.repeat(12));
    const progress = await page.getByRole('button', { name: 'Session progress' }).boundingBox();
    const picker = await page.getByRole('button', { name: 'Model and effort' }).boundingBox();
    if (!progress || !picker || progress.x + progress.width > picker.x || picker.x + picker.width > 320 ||
        Math.abs(progress.y - picker.y) > 5 || await page.getByText('Desktop has control').count()) {
      throw new Error('Progress and model picker do not share the header');
    }
    const steer = page.locator('.compose-tools .send[aria-label="Steer"]');
    await steer.waitFor();
    if (!await steer.evaluate(el => {
      const box = el.getBoundingClientRect();
      return box.bottom <= innerHeight && el.contains(document.elementFromPoint(box.x + 15, box.y + 15));
    })) throw new Error('Steer is covered');
    await page.screenshot({ path: join(OUT, 'busy-keyboard.png'), scale: 'css' });
  });

  await scenario('draft: portrait keyboard and suggestions keep the final line and Send visible', 'route=conversation&session=s-idle&theme=vector-amoled', async page => {
    const picker = page.locator('.chat-details').getByRole('button', { name: 'Model and effort' });
    await picker.tap();
    await page.getByRole('dialog').getByPlaceholder('Filter models').waitFor();
    await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).tap();
    await page.locator('.composer input[type=file]:not([capture])').setInputFiles({
      name: 'screenshot.png', mimeType: 'image/png', buffer: await page.screenshot(),
    });
    const message = page.getByLabel('Message', { exact: true });
    await message.fill('Long draft with an attachment.\n'.repeat(16) + 'Last visible line');
    const send = page.locator('.compose-tools .send:enabled');
    await send.waitFor();
    for (const height of [452, 407, 371, 452]) {
      await page.setViewportSize({ width: 362, height });
      await page.waitForFunction(() => {
        const el = document.querySelector<HTMLTextAreaElement>('.compose-text')!;
        return el.scrollTop + el.clientHeight >= el.scrollHeight - 1;
      });
      for (const control of [message, send]) {
        if (!await control.evaluate(el => {
          const box = el.getBoundingClientRect();
          return box.bottom <= innerHeight + 1 && box.top >= 0 &&
            el.contains(document.elementFromPoint(box.x + box.width / 2, box.bottom - 6));
        })) throw new Error(`Keyboard obscured a control at ${height}px`);
      }
      if (height === 407) await page.screenshot({ path: join(OUT, 'keyboard-suggestions.png'), scale: 'css' });
    }
    await message.press('Enter');
    await message.press('x');
    await send.tap();
    await page.waitForFunction(() => document.querySelector<HTMLTextAreaElement>('.compose-text')?.value === '');
  });

  await scenario('draft: landscape keyboard keeps message and send visible at maximum scale', 'route=settings&section=appearance', async page => {
    await page.getByLabel('Application scale').selectOption({ label: '130%' });
    await page.goto('about:blank');
    await page.goto(smoke.url('route=conversation&session=s-idle'));
    const message = page.getByLabel('Message', { exact: true });
    await message.fill('Landscape draft');
    for (const height of [408, 161, 408]) {
      await page.setViewportSize({ width: 867, height });
      for (const control of [message, page.locator('.compose-tools .send')]) {
        const visible = await control.evaluate(el => {
          const r = el.getBoundingClientRect();
          return r.top >= 0 && r.bottom <= innerHeight && el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
        });
        if (!visible) throw Error(`Composer clipped at ${height}px`);
      }
    }
    await page.setViewportSize({ width: 432, height: 900 });
    await page.getByRole('button', { name: 'Session actions' }).waitFor();
    if (await message.inputValue() !== 'Landscape draft') throw Error('Lost draft on rotation');
  });

  await scenario('draft: session tabs isolate drafts and protect pending attachments', 'route=sessions&theme=vector-light', async page => {
    await page.setViewportSize({ width: 320, height: 720 });
    await openSession(page, 'Refactor tmux launcher');
    const message = page.getByLabel('Message', { exact: true });
    const tabs = page.getByRole('navigation', { name: 'Open sessions' });
    const switchTo = async (title: string) => {
      await tabs.getByRole('button', { name: title }).tap();
      await tabs.getByRole('heading', { name: title }).waitFor();
    };
    const working = tabs.getByRole('button', { name: 'Ship mobile relay' });
    await working.locator('.busy').waitFor();
    await tabs.locator('[aria-current] .dot:not(.off)').waitFor();
    await tabs.getByRole('button', { name: 'Cut the 0.10 release' }).locator('.focus-alert').waitFor();
    await message.fill('Keep this draft');
    await switchTo('Ship mobile relay');
    const spinner = tabs.locator('[aria-current] .busy');
    await spinner.waitFor();
    if (!await spinner.evaluate(el => el.getAnimations().some(a => a.playState === 'running'))) {
      throw new Error('Working tab lost its spinner animation when selected');
    }
    await page.screenshot({ path: join(OUT, 'session-tabs.png'), scale: 'css' });
    if (await message.inputValue() !== '') throw new Error('other session received the draft');
    await switchTo('Refactor tmux launcher');
    if (await message.inputValue() !== 'Keep this draft') throw new Error('draft lost after a round trip');
    await page.locator('.composer input[type=file]:not([capture])').setInputFiles({
      name: 'review.txt', mimeType: 'text/plain', buffer: Buffer.from('review'),
    });
    await tabs.getByRole('button', { name: 'Ship mobile relay' }).tap();
    await page.getByText('Send or remove attached files before switching sessions.').waitFor();
    await page.getByLabel('Remove review.txt').tap();
    await switchTo('Ship mobile relay');
    await page.getByRole('button', { name: 'Back', exact: true }).tap();
    await page.locator('.session').first().waitFor();
  });

  await scenario('agents: long nested tasks fit the hierarchy and inspector', 'route=agents', async (page) => {
    await page.setViewportSize({ width: 320, height: 720 });
    await page.locator('.agent-find').tap();
    const row = page.locator('.agent-row', { hasText: 'phone-dashboard-expanded-02.png' });
    const filter = page.getByRole('searchbox', { name: 'Filter subagents by task' }).first();
    await filter.fill('phone-dashboard-expanded-02.png');
    await row.waitFor();
    if (await page.locator('.agent-row').count() !== 1) throw new Error('task search did not narrow the agent list');
    await filter.clear();
    await row.waitFor();
    await page.evaluate(() => document.fonts.ready);
    const checkBounds = async () => {
      const overflow = await page.locator('.agent-tree, .agent-row, .agent-meta, .agent-panel, .agent-metrics, .agents-home .body, .explorer-tabs').evaluateAll((items) =>
        items.filter((item) => item.scrollWidth > item.clientWidth + 1).map((item) => item.className),
      );
      if (overflow.length) throw new Error(`Overflowing subagent content: ${overflow.join(', ')}`);
    };
    await checkBounds();
    await row.click();
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('button', { name: 'Transcript' }).waitFor();
    await checkBounds();
    const title = dialog.locator('h4');
    if (await title.evaluate((el) => el.scrollWidth > el.clientWidth || el.scrollHeight > el.clientHeight)) {
      throw new Error('Expanded task title is clipped');
    }
    const body = page.locator('.agents-home .body');
    const scroll = await body.evaluate(node => node.scrollTop);
    await dialog.getByLabel('Close', { exact: true }).tap();
    if (await body.evaluate(node => node.scrollTop) !== scroll) throw new Error('inspector lost the list position');
    await checkBounds();
  });

  await scenario('agents: filters, isolated steering, stop confirmation and revive', 'route=agents&theme=vector-light', async page => {
    const commands = smoke.gateway.agentCommands;
    const dialog = page.getByRole('dialog');
    const close = () => dialog.getByLabel('Close', { exact: true }).tap();
    const task = (name: string) => page.locator('.agent-row', { hasText: name }).tap();
    const filters = page.getByRole('group', { name: 'Agent status' });
    await filters.getByText(/Running/).tap();
    await task('Smoke harness');
    await dialog.locator('code', { hasText: 'client.ts' }).waitFor();
    await dialog.getByRole('textbox').fill('Only for Harness');
    await close();
    await task('Conversation screens');
    await dialog.getByText('bash · echo `date`', { exact: true }).waitFor();
    if (await dialog.getByRole('textbox').inputValue()) throw new Error('draft leaked to a sibling');
    await dialog.getByRole('textbox').fill('Only for Convo');
    await dialog.getByLabel('Send', { exact: true }).tap();
    await page.getByText('Sent to Conversation screens.').waitFor();
    const sent = commands.at(-1);
    if (sent?.op !== 'agent_chat' || sent.agent !== 'PwaConvo' || sent.text !== 'Only for Convo') throw new Error('wrong agent message');
    await close();
    await task('Smoke harness');
    if (await dialog.getByRole('textbox').inputValue() !== 'Only for Harness') throw new Error('draft not restored');
    await dialog.getByText('Stop agent').tap();
    await dialog.getByText('Cancel').tap();
    if (commands.at(-1) !== sent) throw new Error('cancel stopped a subagent');
    await dialog.getByText('Stop agent').tap();
    await dialog.getByRole('button', { name: 'Stop agent' }).tap();
    await page.getByText('Smoke harness + plumbing stopped.').waitFor();
    const stopped = commands.at(-1);
    if (stopped?.op !== 'agent_kill' || stopped.agent !== 'PwaHarness') throw new Error('wrong stop target');
    await close();
    await filters.getByText(/Failed/).tap();
    await task('Gateway push');
    await dialog.getByText(/2 failures/).waitFor();
    await close();
    await filters.getByText(/Completed/).tap();
    await task('Device ops');
    await dialog.getByRole('button', { name: 'Revive' }).tap();
    await page.getByText('Device ops revived.').waitFor();
    const revived = commands.at(-1);
    if (revived?.op !== 'agent_revive' || revived.agent !== 'GwDevice') throw new Error('wrong revive target');
  });

  await scenario('agents: legacy desktop falls back to recent conversation', 'route=agents&gw=v1', async page => {
    await page.getByText('No matching subagents in the recent conversation.').waitFor();
    if (await page.locator('.agent-panel, .explorer-tabs').count()) throw new Error('advertised unsupported agent operations');
    await page.getByRole('button', { name: 'Chat', exact: true }).tap();
    await page.locator('.composer').waitFor();
  });

  await scenario('agents: completed agent transcript and swipe stay on the right parent', 'route=agents', async (page, context) => {
    await page.locator('.agent-row', { hasText: 'PWA foundation' }).tap();
    await page.getByRole('dialog').getByRole('button', { name: 'Transcript' }).tap();
    await page.getByText('Investigate why PwaCore reports flaky reconnects.').waitFor();
    await page.getByRole('button', { name: 'Back', exact: true }).tap();
    const card = page.locator('.parent-card .focus-open');
    await card.getByText('Ship mobile relay').waitFor();
    const box = await card.boundingBox();
    if (!box) throw new Error('missing parent card');
    const cdp = await context.newCDPSession(page);
    const y = box.y + box.height / 2;
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x: box.x + box.width - 12, y }] });
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: box.x + 12, y }] });
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    await card.getByText('Cut the 0.10 release').waitFor();
    await page.locator('.agent-row', { hasText: 'PwaWorker' }).waitFor();
    if (await page.locator('.agent-row', { hasText: 'PwaHarness' }).count()) throw new Error('previous session leaked into list');
  });

  await scenario('agents: grouped search, session selection and back', 'route=agents', async page => {
    await page.getByRole('button', { name: 'Agent views' }).tap();
    await page.getByRole('dialog').getByText('All sessions').tap();
    const parent = page.locator('.agent-parent-row').first().locator('button').first();
    await parent.tap();
    await page.locator('.agent-row', { hasText: 'PwaHarness' }).first().waitFor({ state: 'detached' });
    await page.locator('.agent-find').tap();
    const search = page.getByRole('searchbox');
    await search.fill('Worker');
    await page.waitForFunction(() => document.querySelectorAll('.agent-row').length === 8);
    await search.fill('Scout phone-dashboard');
    await page.locator('.agent-row', { hasText: 'PwaHarness.Scout' }).waitFor();
    await page.locator('.agent-parent-row', { hasText: 'Refactor tmux launcher' }).waitFor({ state: 'detached' });
    await search.clear();
    await page.reload();
    await page.locator('.agent-view', { hasText: 'All sessions' }).waitFor();
    await page.getByRole('button', { name: 'Inspect Refactor tmux launcher' }).tap();
    await page.locator('.parent-card').getByText('Refactor tmux launcher').waitFor();
    await page.getByRole('button', { name: 'Chat', exact: true }).tap();
    await page.locator('.composer').waitFor();
    await page.getByRole('button', { name: 'Back', exact: true }).tap();
    await page.locator('.parent-card').getByText('Refactor tmux launcher').waitFor();
  });

  const recoveryGateway = smoke.gateway;
  const { permissions, checkpoints, currentBranch, accounts, preference } = recoveryGateway;
  try {
    await scenario('recovery: review, cancel, restore and inspect safety copy', 'route=conversation&session=s-idle', async page => {
      const tap = (name: string) => page.getByRole('button', { name, exact: true }).tap();
      await tap('Session actions');
      await page.getByRole('button', { name: /^Checkpoints/ }).tap();
      await page.getByText('Checkpoint #12', { exact: true }).tap();
      await page.getByText('+12 −48').waitFor();
      await tap('Review rollback');
      await tap('Cancel');
      if (recoveryGateway.checkpoints !== checkpoints) throw Error('Restored on cancel');
      await tap('Review rollback');
      await tap('Restore files');
      await page.getByText('Restored 3 files').waitFor();
      await tap('Review safety checkpoint #13');
      await page.getByRole('dialog').getByText('Checkpoint #13').waitFor();
    });
    await scenario('recovery: busy session cannot restore', 'route=checkpoints&session=s-convo', async page => {
      await page.getByText('Checkpoint #12', { exact: true }).tap();
      await page.getByText(/Wait for this session/).waitFor();
      if (await page.getByText('Review rollback').isEnabled()) throw Error('Busy restore');
    });
    await scenario('recovery: local branch confirmation', 'route=worktrees&project=p-ompdeck', async page => {
      await page.getByRole('button', { name: /Switch branch/ }).tap();
      await page.getByLabel('Local branch').selectOption('release/0.10');
      await page.getByText('Review switch').tap();
      if (recoveryGateway.currentBranch !== currentBranch) throw Error('Switched before confirmation');
      await page.getByRole('dialog').getByRole('button', { name: 'Switch branch' }).tap();
      await page.getByText('Switched to release/0.10.').waitFor();
      if (recoveryGateway.currentBranch !== 'release/0.10') throw Error('Wrong branch');
    });
    await scenario('recovery: project preference, global order, quota and sign-out', 'route=settings&section=usage', async page => {
      await page.getByRole('button', { name: 'Accounts', exact: true }).tap();
      const scope = page.getByLabel('Preference scope');
      await scope.selectOption('p-ompdeck');
      await page.getByText('Prefer here').last().tap();
      const dialog = page.getByRole('dialog');
      await dialog.getByText('.omp/config.yml').waitFor();
      await dialog.getByText('Save preference').tap();
      await dialog.waitFor({ state: 'hidden' });
      const c = recoveryGateway.preference;
      if (c?.type !== 'prefer' || c.project !== 'p-ompdeck' || c.id !== 'routing-1') throw Error('Wrong scope');
      await scope.selectOption('');
      await page.getByText('Edit global order').tap();
      await dialog.getByText('Move up').last().tap();
      await dialog.getByLabel('Reserve %').first().fill('101');
      if (await dialog.getByText('Save global order').isEnabled()) throw Error('Invalid reserve');
      await dialog.getByLabel('Reserve %').first().fill('20');
      await dialog.getByLabel('Reclaim %').first().fill('55');
      await dialog.getByText('Save global order').tap();
      await page.getByText('Reserve 20% · Reclaim 55%').waitFor();
      await page.getByText('Sign out', { exact: true }).first().tap();
      await dialog.getByText('Sign out', { exact: true }).tap();
      await dialog.waitFor({ state: 'hidden' });
      if (recoveryGateway.accounts.some(a => a.id === 'stored-0')) throw Error('Credential still listed');
    });
    recoveryGateway.permissions = { manage: false, control: true };
    await scenario('recovery: read-only preview and offline guard', 'route=checkpoints&session=s-idle', async (page, context) => {
      await page.getByText('Checkpoint #12', { exact: true }).tap();
      await page.getByText(/Manage permission is required/).waitFor();
      await context.setOffline(true);
      smoke.disconnectDevices();
      await page.getByText('Reconnect to restore files.').waitFor();
      if (await page.getByText('Review rollback').isEnabled()) throw Error('Offline restore');
    });
    recoveryGateway.recoverySupported = false;
    await scenario('recovery: unsupported gateway', 'route=settings&section=accounts', async page => {
      await page.getByText('Update OmpDeck on the desktop', { exact: true }).waitFor();
    });
  } finally {
    Object.assign(recoveryGateway, { permissions, checkpoints, currentBranch, accounts, preference, recoverySupported: true });
  }

  await scenario('team: dependencies, results, conflicts and linked conversation', 'route=agents', async page => {
    const button = (name: string) => page.getByRole('button', { name, exact: true });
    await button('Orchestration').tap();
    await page.getByText('After #1 Refactor tmux launcher · #2 Verify mobile relay').waitFor();
    await button('Results').tap();
    await page.locator('.team-step strong', { hasText: 'Launcher tests passed.' }).waitFor();
    await page.locator('.team-report li strong', { hasText: 'Connected' }).waitFor();
    await page.locator('.team-node.child details code', { hasText: 'launcher' }).waitFor();
    await page.screenshot({ path: join(OUT, 'team-preview.png') });
    await button('Risks').tap();
    await page.getByText('src/launcher.rs').waitFor();
    await page.getByText('Cargo.toml').waitFor();
    await page.getByText(/Incomplete comparison/).waitFor();
    await button('Open chat').tap();
    await page.getByLabel('Message', { exact: true }).fill('draft for child');
    await page.locator('.session-tabs [aria-current]', { hasText: 'Refactor tmux launcher' }).waitFor();
    await button('Back').tap();
    await page.getByText('Fan-out plan').waitFor();
    const gw = smoke.gateway;
    const old = gw.team;
    try {
      gw.team = [];
      gw.changed('orchestration');
      await page.getByText('No linked sessions or plans yet').waitFor();
    } finally { gw.team = old; gw.changed('orchestration'); }
  });

  const teamGateway = smoke.gateway;
  const originalDefinitions = teamGateway.definitions;
  const teamPermissions = teamGateway.permissions;
  try {
    teamGateway.definitions = fixtures.definitions();
    await scenario('team: ordered fallbacks, effort, built-in override and enable state', 'route=settings&section=task-agents', async page => {
      const tap = (name: string) => page.getByRole('button', { name, exact: true }).tap();
      const scout = page.locator('.definitions .hub-row', { hasText: 'scout' });
      const enabled = page.getByRole('switch', { name: 'Enabled' });
      await scout.tap();
      await tap('Edit models');
      // A built-in starts from what it runs on now.
      await page.getByRole('button', { name: 'Primary model: @smol' }).waitFor();
      if (await page.getByRole('button', { name: 'Save models' }).isEnabled()) throw new Error('Nothing to save yet');
      await tap('Add fallback');
      await page.locator('.picker-head', { hasText: 'openai' }).tap();
      await page.locator('.picker-row', { hasText: 'GPT-5.1' }).tap();
      const effort = page.getByLabel('Fallback 1 effort');
      if ((await effort.locator('option').allTextContents()).join() !== 'Default,auto,off,minimal,low,medium,high') throw new Error('Efforts of another model');
      await effort.selectOption('high');
      await tap('Move Fallback 1 up');
      // A replaced model keeps an effort it has too.
      await tap('Primary model: GPT-5.1');
      await page.getByLabel('Search models').fill('opus');
      await page.locator('.picker-row', { hasText: 'Claude Opus 4.5' }).tap();
      await tap('Save models');
      await scout.getByText('Claude Opus 4.5 · high · +1 fallback').waitFor();
      await scout.getByText('Override', { exact: true }).waitFor();
      const saved = teamGateway.definitions.flatMap(d => d.agents).find(a => a.name === 'scout')?.model_override;
      if (saved !== 'anthropic/claude-opus-4-5:high, @smol') throw new Error(`Saved ${saved}`);
      await scout.tap();
      await enabled.tap();
      await scout.getByText('Off').waitFor();
      await scout.tap();
      await enabled.tap();
      await scout.getByText('Off').waitFor({ state: 'detached' });
      await scout.tap();
      await tap('Remove override');
      await scout.getByText('@smol', { exact: true }).waitFor();
    });

    teamGateway.models = fixtures.manyModels();
    teamGateway.modelFavorites = ['opencode-go/Muse-2', 'gone/retired'];
    await scenario('team: every provider of a large catalogue, without overlap, and an edit that outlives a reconnect', 'route=settings&section=task-agents', async page => {
      const tap = (name: string) => page.getByRole('button', { name, exact: true }).tap();
      const heads = page.locator('.picker-head');
      const rows = page.locator('.picker-row');
      const laidOut = async () => {
        const problem = await page.evaluate(() => {
          const list = document.querySelector('.model-picker-list')!;
          if (list.scrollWidth > list.clientWidth) return 'The list scrolls sideways';
          if (list.closest('.sheet')!.getBoundingClientRect().bottom - list.getBoundingClientRect().bottom > 2) return 'The list ends above the bottom of the sheet';
          const boxes = [...list.querySelectorAll('.picker-row, .picker-more')].map(row => ({ row, box: row.getBoundingClientRect() }));
          for (const [i, { row, box }] of boxes.entries()) {
            if (row.scrollHeight > row.clientHeight + 1 || box.height < 44) return `Clipped: ${row.textContent}`;
            const next = boxes[i + 1];
            if (next && next.box.top < box.bottom - 0.5) return `Overlap: ${row.textContent}`;
          }
          return null;
        });
        if (problem) throw new Error(problem);
      };
      await page.locator('.definitions .hub-row', { hasText: 'scout' }).tap();
      await tap('Edit models');
      await tap('Add fallback');
      await page.locator('.model-picker-list[aria-busy=false]').waitFor();
      const providers = ['Model roles1', 'Favorites2', 'anthropic3', 'commandcode119', 'nanogpt1,360', 'openai-codex1', 'opencode-go34'];
      if ((await heads.allTextContents()).join() !== providers.join()) throw new Error(`Sections: ${await heads.allTextContents()}`);
      const height = (await page.getByRole('dialog').boundingBox())!.height;
      await page.screenshot({ path: join(OUT, 'agent-picker.png'), scale: 'css' });
      await heads.filter({ hasText: 'nanogpt' }).tap();
      if (await rows.count() !== 100) throw new Error('A long provider is not cut to a page');
      await laidOut();
      await page.screenshot({ path: join(OUT, 'agent-picker-open.png'), scale: 'css' });
      await tap('Show all 1,360 in nanogpt');
      if (await rows.count() !== 1360) throw new Error('Models missing');
      await rows.last().scrollIntoViewIfNeeded();
      await laidOut();
      // Another provider opens at its own header, not where the long list was.
      await heads.filter({ hasText: 'opencode-go' }).tap();
      await rows.first().waitFor();
      const [list, head] = [await page.locator('.model-picker-list').boundingBox(), await heads.filter({ hasText: 'opencode-go' }).boundingBox()];
      if (await rows.count() !== 34 || head!.y < list!.y - 1 || head!.y > list!.y + list!.height - 50) throw new Error('The opened provider is out of sight');
      await laidOut();
      const search = page.getByLabel('Search models');
      await search.fill('astra');
      await rows.filter({ hasText: 'GPT 6.3 Astra' }).waitFor();
      if (Math.abs((await page.getByRole('dialog').boundingBox())!.height - height) > 1) throw new Error('The sheet jumps while searching');
      await search.fill('no-such-model');
      await page.getByText('No listed model matches.').waitFor();
      // A refresh that fails says so and keeps the list.
      await search.fill('');
      await page.context().setOffline(true);
      smoke.disconnectDevices();
      await tap('Refresh models');
      await page.getByText('Could not refresh the models').waitFor();
      if (await heads.count() !== providers.length) throw new Error('A failed refresh emptied the list');
      await page.context().setOffline(false);
      await page.waitForFunction(() => document.querySelector('.offline, .recovery-banner') === null);
      // Android's Back presses Close: it leaves the picker, not the edit.
      await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).tap();
      await page.getByRole('button', { name: 'Primary model: @smol' }).waitFor();
      await tap('Add fallback');
      await search.fill('claude-*');
      await page.getByRole('button', { name: /Use “claude-\*”/ }).tap();
      await page.getByRole('button', { name: 'Fallback 1 model: claude-*' }).waitFor();
      // The connection drops and comes back while editing.
      const listing = teamGateway.agentListing;
      smoke.disconnectDevices();
      await page.waitForFunction(() => document.querySelector('.agent-editor:disabled') !== null);
      await page.locator('.agent-editor:enabled').waitFor();
      if (teamGateway.agentListing === listing) throw new Error('No new listing after the reconnect');
      await tap('Save models');
      await page.getByText('@smol · +1 fallback').waitFor();
      const saved = teamGateway.definitions.flatMap(d => d.agents).find(a => a.name === 'scout')?.model_override;
      if (saved !== '@smol, claude-*') throw new Error(`Saved ${saved}`);
    });
    teamGateway.models = fixtures.models();
    teamGateway.modelFavorites = [];

    await scenario('team: project copy, create, prompt, cancel and delete', 'route=agents', async page => {
      const tap = (name: string) => page.getByRole('button', { name, exact: true }).tap();
      await tap('Task agents');
      await page.getByLabel('Project scope').selectOption('p-ompdeck');
      await page.locator('.definitions .hub-row', { hasText: 'reviewer' }).tap();
      await tap('Customize');
      await page.getByLabel('Save in').selectOption({ label: '~/PersProject/OmpDeck' });
      await tap('Create copy');
      await page.getByText('Replaced', { exact: true }).waitFor();
      await tap('New agent');
      await page.getByLabel('Name', { exact: true }).fill('test-agent');
      await page.getByLabel('Description', { exact: true }).fill('Check the release');
      await page.getByLabel('System prompt').fill('Check builds');
      await tap('Create agent');
      const custom = page.locator('.definitions .hub-row', { hasText: 'test-agent' });
      await custom.tap();
      await tap('Edit prompt');
      await page.getByLabel('System prompt').fill('Check builds and tests');
      await tap('Save prompt');
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      await custom.tap();
      await page.getByText('System prompt', { exact: true }).tap();
      await page.getByText('Check builds and tests').waitFor();
      await tap('Delete agent');
      await tap('Cancel');
      await page.screenshot({ path: join(OUT, 'agent-sheet.png'), scale: 'css' });
      await tap('Delete agent');
      await tap('Confirm deletion');
      await page.getByRole('dialog').waitFor({ state: 'detached' });
      await page.getByText('release-check').waitFor();
      if (await custom.count()) throw new Error('Agent was not deleted');
    });
    teamGateway.permissions = { control: true, manage: false };
    await scenario('team: view-only catalog and offline controls', 'route=settings&section=task-agents', async (page, context) => {
      await page.locator('.definitions strong', { hasText: 'builds' }).waitFor();
      await page.getByText('release-check').tap();
      const dialog = page.getByRole('dialog');
      await dialog.getByText('System prompt', { exact: true }).tap();
      await dialog.locator('li strong', { hasText: 'requested files' }).waitFor();
      await page.screenshot({ path: join(OUT, 'prompt-preview.png') });
      const raw = '# Inspect\n\n- Read **requested files**.\n';
      await context.grantPermissions(['clipboard-read', 'clipboard-write']);
      await dialog.getByRole('button', { name: 'Copy', exact: true }).tap();
      if (await page.evaluate(() => navigator.clipboard.readText()) !== raw) throw new Error('prompt copy lost markup');
      await dialog.getByRole('switch', { name: 'Raw source' }).tap();
      if (await dialog.locator('.prose-source').textContent() !== raw) throw new Error('prompt source changed');
      if (await page.getByRole('button', { name: 'Edit prompt' }).isEnabled()) throw new Error('write without Manage');
      await page.getByLabel('Close', { exact: true }).tap();
      await context.setOffline(true);
      smoke.disconnectDevices();
      await page.locator('button[aria-label="Reload agents"]:disabled').waitFor();
      await page.getByText('release-check').waitFor();
    });
    teamGateway.teamSupported = false;
    await scenario('team: an older gateway does not offer orchestration', 'route=agents', async page => {
      await page.locator('.agent-view').waitFor();
      await page.getByText('Ship mobile relay').first().waitFor();
      if (await page.locator('.team-links').count()) throw new Error('Unsupported team features');
      await page.getByRole('button', { name: 'Find', exact: true }).tap();
      await page.getByLabel('Search everywhere').fill('orchestration');
      if (await page.locator('.quick-row b', { hasText: 'Orchestration' }).count()) throw new Error('Unsupported command');
    });
  } finally {
    teamGateway.teamSupported = true;
    teamGateway.permissions = teamPermissions;
    teamGateway.definitions = originalDefinitions;
  }

  const changesRoute = 'route=changes&project=p-ompdeck&display=~%2FPersProject%2FOmpDeck';
  const reviewGateway = smoke.gateway;
  await scenario('review: comment on a commit and on uncommitted lines, reload, send', changesRoute, async page => {
    const dialog = page.getByRole('dialog');
    const comment = async (line: string, text: string, second?: string) => {
      await dialog.locator('.drow', { hasText: line }).first().tap();
      if (second !== undefined) await dialog.locator('.drow', { hasText: second }).first().tap();
      await dialog.getByRole('button', { name: '✎ Comment' }).tap();
      await dialog.getByLabel('Comment', { exact: true }).fill(text);
      await dialog.getByRole('button', { name: 'Add comment' }).tap();
      await dialog.locator('.inline-comment', { hasText: text }).waitFor();
    };
    const close = () => dialog.getByRole('button', { name: 'Close', exact: true }).tap();
    // The commit's diff, with a range and a deleted line.
    await page.locator('.scope-pill').tap();
    await dialog.getByText('Commits on this branch').waitFor();
    await page.waitForTimeout(400);
    await page.screenshot({ path: join(OUT, 'review-scope.png'), scale: 'css' });
    await dialog.getByText('Announce the slice 4 features').tap();
    await page.locator('.scope-pill', { hasText: 'aaaaaaa Announce' }).waitFor();
    await page.locator('.session.compared').getByText('pwa/src/app/client.ts', { exact: true }).tap();
    await comment('+/** Whether the gateway', 'Say which one', '+  return welcome !== null');
    await comment('-export const DEVICE_FEATURES', 'Was this used?');
    await page.screenshot({ path: join(OUT, 'review-commit.png'), scale: 'css' });
    const about = reviewGateway.comments.map(c => c.at);
    if (about[0]?.about.type !== 'commit' || about[0].end - about[0].start !== 2 || about[0].quote.length !== 3) throw new Error(`wrong range: ${JSON.stringify(about[0])}`);
    if (about[1]?.side !== 'old' || about[1].quote[0] !== 'export const DEVICE_FEATURES: readonly string[] = [];') throw new Error(`wrong deleted line: ${JSON.stringify(about[1])}`);
    if (reviewGateway.comparedDiffs[0] !== `pwa/src/app/client.ts ${'a'.repeat(40)}`) throw new Error('wrong diff asked for');
    await close();
    // Everything since main: the commit's comments stay with the commit.
    await page.locator('.scope-pill').tap();
    await dialog.getByText('Everything since main').tap();
    await page.locator('.scope-pill', { hasText: 'Since main' }).waitFor();
    if ((await page.locator('.session.compared').count()) !== 3) throw new Error('wrong branch listing');
    await page.locator('.session.compared').getByText('pwa/src/app/client.ts', { exact: true }).tap();
    await dialog.locator('.drow').first().waitFor();
    if (await dialog.locator('.inline-comment').count()) throw new Error('a commit comment in the branch diff');
    await comment('+    this.#sendPresence();', 'Only once?');
    await close();
    // Kept by the desktop: there after a reload, in the uncommitted diff, which reads it too.
    await page.reload();
    await page.locator('.review-pill', { hasText: 'Review · 3' }).waitFor();
    await page.locator('.changes .session').getByText('pwa/src/app/client.ts', { exact: true }).tap();
    await dialog.locator('.inline-comment', { hasText: 'Only once?' }).tap();
    await dialog.getByLabel('Comment', { exact: true }).fill('Only once per link?');
    await dialog.getByRole('button', { name: 'Save' }).tap();
    await dialog.locator('.inline-comment', { hasText: 'Only once per link?' }).waitFor();
    await close();
    // The desktop followed the lines.
    reviewGateway.comments = reviewGateway.comments.map((c, i) => (i === 2 ? { ...c, place: 'gone' as const } : c));
    reviewGateway.changed('review');
    await page.locator('.review-pill').tap();
    await dialog.getByText('lines deleted since').waitFor();
    await dialog.getByText('aaaaaaa Announce the slice 4 features').first().waitFor();
    await dialog.getByLabel('General comment').fill('Nice work');
    if (!(await dialog.getByRole('button', { name: '⇥ Insert into omp' }).isDisabled())) throw new Error('an unsaved general comment would be left out');
    await dialog.getByRole('button', { name: 'Add general comment' }).tap();
    await dialog.locator('.review-item', { hasText: 'Nice work' }).waitFor();
    await dialog.locator('.review-item', { hasText: 'Was this used?' }).getByRole('button', { name: 'Delete comment' }).tap();
    await dialog.getByText('Review · 3 comments').waitFor();
    await page.screenshot({ path: join(OUT, 'review-sheet.png'), scale: 'css' });
    await dialog.getByRole('button', { name: '⇥ Insert into omp' }).tap();
    await dialog.waitFor({ state: 'detached' });
    await page.locator('.review-pill', { hasText: /^Review$/ }).waitFor();
  });

  await scenario('review: mark files as reviewed, one after the other', changesRoute, async page => {
    const dialog = page.getByRole('dialog');
    const box = (file: string) => page.getByRole('checkbox', { name: `Reviewed ${file}`, exact: true });
    const checked = async (file: string, value: string) => {
      await page.locator(`[aria-label="Reviewed ${file}"][aria-checked="${value}"]`).waitFor();
    };
    await page.getByText('0 of 9 reviewed').waitFor();
    // A file with staged and unstaged edits is two diffs; the first is marked with what was on screen.
    await page.getByRole('button', { name: 'Start review' }).tap();
    await dialog.getByRole('heading', { name: 'pwa/src/app/client.ts' }).waitFor();
    await dialog.getByRole('button', { name: 'Mark reviewed' }).tap();
    await dialog.locator('.segmented button[aria-pressed="true"]', { hasText: 'staged' }).waitFor();
    await dialog.locator('.drow').first().waitFor();
    await page.screenshot({ path: join(OUT, 'review-mark-diff.png'), scale: 'css' });
    await dialog.getByRole('button', { name: 'Mark reviewed' }).tap();
    await dialog.getByRole('heading', { name: 'pwa/src/app/transfer.ts' }).waitFor();
    if (reviewGateway.marksSeen.join() !== 'pwa/src/app/client.ts#1,pwa/src/app/client.ts#1') throw new Error(`marked without saying what was seen: ${JSON.stringify(reviewGateway.marksSeen)}`);
    await dialog.getByRole('button', { name: 'Close', exact: true }).tap();
    await checked('pwa/src/app/client.ts', 'true');
    // The desktop takes its time to answer. Whoever left the diff meanwhile is not taken to the next one.
    const late = async (leave: () => Promise<void>) => {
      let answer = () => {};
      reviewGateway.marksHold = new Promise(resolve => {
        answer = resolve;
      });
      const asked = reviewGateway.marksSeen.length;
      try {
        await dialog.getByRole('button', { name: 'Mark reviewed' }).tap();
        const until = Date.now() + TIMEOUT;
        while (reviewGateway.marksSeen.length === asked) {
          if (Date.now() > until) throw new Error('the mark did not reach the desktop');
          await page.waitForTimeout(20);
        }
        await leave();
      } finally {
        reviewGateway.marksHold = null;
        answer();
      }
      // Long enough for the answer to arrive and be acted on.
      await page.waitForTimeout(400);
    };
    const clear = async () => {
      reviewGateway.marks.clear();
      reviewGateway.changed('marks');
      await page.getByText('0 of 9 reviewed').waitFor();
    };
    await clear();
    await page.getByRole('button', { name: 'Start review' }).tap();
    await late(() => dialog.getByRole('button', { name: 'Close', exact: true }).tap());
    if (await dialog.count()) throw new Error('a late answer opened the next diff');
    await clear();
    await page.getByRole('button', { name: 'Start review' }).tap();
    const show = async (side: string) => {
      await dialog.getByRole('button', { name: side, exact: true }).tap();
      await dialog.locator('.segmented button[aria-pressed="true"]').getByText(side, { exact: true }).waitFor();
      await dialog.locator('.drow').first().waitFor();
    };
    // After the staged side comes another file.
    await show('staged');
    await late(() => show('unstaged'));
    await dialog.getByRole('heading', { name: 'pwa/src/app/client.ts' }).waitFor();
    await dialog.locator('.segmented button[aria-pressed="true"]').getByText('unstaged', { exact: true }).waitFor();
    // Whoever stays goes on, by the marks as they are when the answer comes.
    await late(async () => {
      const others = (['unstaged', 'staged', 'untracked'] as const).map(side => ({ path: 'pwa/src/app/transfer.ts', side, changed: false }));
      reviewGateway.marks.set('uncommitted', [...(reviewGateway.marks.get('uncommitted') ?? []), ...others]);
      reviewGateway.changed('marks');
      await checked('pwa/src/app/transfer.ts', 'true');
    });
    await dialog.getByRole('heading', { name: 'pwa/src/app/transfer.ts' }).waitFor({ state: 'detached' });
    await dialog.getByRole('heading', { name: 'pwa/src/app/client.ts' }).waitFor({ state: 'detached' });
    await dialog.getByRole('button', { name: 'Close', exact: true }).tap();
    await clear();
    reviewGateway.marks.set('uncommitted', (['unstaged', 'staged'] as const).map(side => ({ path: 'pwa/src/app/client.ts', side, changed: false })));
    reviewGateway.changed('marks');
    await checked('pwa/src/app/client.ts', 'true');
    await box('Cargo.lock').tap();
    await page.getByText('2 of 9 reviewed').waitFor();
    // It changes on the desktop afterwards.
    const marks = reviewGateway.marks.get('uncommitted') ?? [];
    reviewGateway.marks.set('uncommitted', marks.map(mark => mark.path === 'Cargo.lock' ? { ...mark, changed: true } : mark));
    reviewGateway.changed('marks');
    await checked('Cargo.lock', 'mixed');
    await page.getByText('1 of 9 reviewed').waitFor();
    await page.screenshot({ path: join(OUT, 'review-marks.png'), scale: 'css' });
    // Actions never reach a file the list hides.
    const actions = page.getByRole('toolbar', { name: 'Selected files' });
    await page.getByRole('button', { name: 'Select pwa/src/app/client.ts' }).tap();
    await actions.getByText('1 selected').waitFor();
    await page.screenshot({ path: join(OUT, 'review-mark-selected.png'), scale: 'css' });
    await page.getByRole('button', { name: 'Hide reviewed' }).tap();
    await box('pwa/src/app/client.ts').waitFor({ state: 'detached' });
    await actions.waitFor({ state: 'detached' });
    await page.reload();
    await checked('pwa/src/app/client.ts', 'true');
    await box('pwa/src/app/client.ts').tap();
    await page.getByText('0 of 9 reviewed').waitFor();
    // A folder has no diff to walk to: the end of the walk says so.
    reviewGateway.marks.set('uncommitted', ['unstaged', 'staged', 'untracked'].flatMap(side =>
      ['src/app/client.ts', 'src/app/transfer.ts', 'src/app/nav.ts', 'src/app/push-client.ts', 'legacy/old-pairing.tsx'].map(file => `pwa/${file}`)
        .concat('crates/deck-remote/src/api.rs', 'docs/notes/mobile-pwa.md')
        .map(path => ({ path, side: side as 'staged', changed: false }))));
    reviewGateway.changed('marks');
    await page.getByText('7 of 9 reviewed').waitFor();
    await page.getByRole('button', { name: 'Next', exact: true }).tap();
    await dialog.getByRole('heading', { name: 'Cargo.lock' }).waitFor();
    await dialog.getByRole('button', { name: 'Mark reviewed' }).tap();
    await page.getByText('Only folders are left: tick them in the list').waitFor();
    await box('pwa/test/smoke/').tap();
    await page.getByText('9 of 9 reviewed').waitFor();
    reviewGateway.marks.clear();
    reviewGateway.changed('marks');
    await page.getByText('0 of 9 reviewed').waitFor();
    // A comparison has its own marks.
    await box('Cargo.lock').tap();
    await page.locator('.scope-pill').tap();
    await dialog.getByText('Everything since main').tap();
    await page.getByText('0 of 3 reviewed').waitFor();
    reviewGateway.marks.clear();
  });

  reviewGateway.comments = [];
  await scenario('review: a view-only phone reads comments', changesRoute, async page => {
    const dialog = page.getByRole('dialog');
    const before = reviewGateway.permissions;
    reviewGateway.permissions = { control: false, manage: false };
    try {
      reviewGateway.comments = [{ id: 7, at: null, place: 'exact', text: 'From the desktop' }];
      await page.reload();
      await page.locator('.review-pill', { hasText: 'Review · 1' }).tap();
      await dialog.getByText('From the desktop').waitFor();
      if (await dialog.getByRole('button', { name: /Delete comment|Discard all|Add general/ }).count()) throw new Error('a view-only phone can change comments');
      await dialog.getByRole('button', { name: 'Close', exact: true }).tap();
      await page.locator('.changes .session').getByText('pwa/src/app/client.ts', { exact: true }).tap();
      await dialog.locator('.drow').first().waitFor();
      if (await dialog.locator('button.drow').count()) throw new Error('a view-only phone can pick lines');
      if (await dialog.getByRole('button', { name: 'Mark reviewed' }).count()) throw new Error('a view-only phone can mark files');
    } finally {
      reviewGateway.permissions = before;
      reviewGateway.comments = [];
    }
  });

  reviewGateway.reviewSupported = false;
  await scenario('review: an older desktop still takes comments, kept on the phone', changesRoute, async page => {
    const dialog = page.getByRole('dialog');
    await page.locator('.changes .session').getByText('pwa/src/app/client.ts', { exact: true }).tap();
    if (await page.locator('.scope-pill, .mark-btn').count()) throw new Error('offers what the desktop cannot do');
    await dialog.locator('.drow', { hasText: '+    this.#sendPresence();' }).tap();
    await dialog.getByRole('button', { name: '✎ Comment' }).tap();
    await dialog.getByLabel('Comment', { exact: true }).fill('Only once?');
    await dialog.getByRole('button', { name: 'Add comment' }).tap();
    await dialog.locator('.inline-comment', { hasText: 'Only once?' }).waitFor();
    if (reviewGateway.comments.length) throw new Error('sent to a desktop that keeps none');
    await dialog.getByRole('button', { name: 'Review · 1' }).tap();
    await dialog.getByRole('button', { name: '⇥ Insert into omp' }).tap();
    await dialog.waitFor({ state: 'detached' });
    await page.locator('.review-pill', { hasText: /^Review$/ }).waitFor();
  });
  reviewGateway.reviewSupported = true;

  await scenario('quick: search projects, open changes and return to Inbox', 'route=inbox', async page => {
    await page.getByRole('button', { name: 'Find', exact: true }).tap();
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('button', { name: 'Projects', exact: true }).tap();
    await dialog.getByRole('searchbox').fill('ompdeck persproject');
    await dialog.getByText('OmpDeck', { exact: true }).tap();
    await dialog.getByText('Refactor tmux launcher').waitFor();
    await dialog.getByText('Changes', { exact: true }).tap();
    await page.locator('.changes .session').first().waitFor();
    await page.goBack();
    await page.locator('.ib-tabs').waitFor();
    await page.getByRole('button', { name: 'Find', exact: true }).tap();
    await dialog.locator('section', { hasText: 'Recent' }).getByText('Changes').waitFor();
    await dialog.getByText('Clear recent').tap();
    await dialog.getByText('Clear recent').waitFor({ state: 'detached' });
    await page.goBack();
    await page.locator('.ib-tabs').waitFor();
    await dialog.waitFor({ state: 'detached' });
  });

  await scenario('quick: keyboard, draft continuity and contextual actions', 'route=conversation&session=s-idle', async page => {
    const message = page.getByLabel('Message', { exact: true });
    await message.fill('keep this draft');
    await page.keyboard.press('Control+Shift+k');
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('searchbox').fill('compact context');
    await page.keyboard.press('Enter');
    await dialog.getByRole('heading', { name: 'Compact context' }).waitFor();
    await dialog.getByRole('button', { name: 'Close' }).tap();
    await page.keyboard.press('Control+Shift+e');
    await dialog.getByRole('searchbox').fill('relay ship');
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Enter');
    await page.locator('.session-tabs [aria-current]', { hasText: 'Ship mobile relay' }).waitFor();
    await page.getByRole('button', { name: 'Find', exact: true }).tap();
    await dialog.getByRole('searchbox').fill('refactor tmux');
    await dialog.getByText('Refactor tmux launcher', { exact: true }).tap();
    await page.waitForFunction(() => document.querySelector<HTMLTextAreaElement>('[aria-label="Message"]')?.value === 'keep this draft');
  });

  await scenario('quick: unified search reaches a subagent and excludes unmatched results', 'route=settings', async page => {
    await page.getByRole('button', { name: 'Find', exact: true }).tap();
    const search = page.getByRole('searchbox');
    await search.fill('does-not-exist-501');
    await page.getByText('No matching results').waitFor();
    await search.fill('PwaHarness');
    await page.locator('.quick-row', { hasText: 'PwaHarness' }).first().tap();
    await page.locator('.subagent-content').waitFor();
    await page.getByRole('button', { name: 'Back', exact: true }).tap();
    await page.locator('.settings-hub').waitFor();
  });

  await scenario('quick: optional drawer, legacy settings and Escape', 'route=settings&section=navigation&gw=v1', async page => {
    await page.getByLabel('Open Find as').selectOption({ label: 'Left drawer' });
    await page.goto('about:blank');
    await page.goto(smoke.url('route=settings&section=navigation&gw=v1'));
    await page.getByRole('button', { name: 'Find', exact: true }).tap();
    const drawer = page.locator('dialog.drawer');
    await drawer.getByText('Sessions', { exact: true }).first().waitFor();
    await drawer.getByRole('searchbox').fill('worktrees');
    if (await drawer.getByText('Worktrees', { exact: true }).count()) throw new Error('unsupported worktrees');
    await drawer.getByRole('searchbox').fill('appearance');
    await drawer.getByText('Appearance').tap();
    await page.getByLabel('Application scale').waitFor();
    await page.getByRole('button', { name: 'Find', exact: true }).tap();
    await page.keyboard.press('Escape');
    await drawer.waitFor({ state: 'detached' });
    await page.getByLabel('Application scale').waitFor();
  });

  await scenario('quick: recent destinations are isolated across desktops', 'route=sessions&desktops=2', async page => {
    await openSession(page, 'Refactor tmux launcher');
    await page.getByRole('button', { name: 'Back', exact: true }).tap();
    const find = page.getByRole('button', { name: 'Find', exact: true });
    await find.tap();
    await page.locator('.quick-list section', { hasText: 'Recent' }).getByText('Refactor tmux launcher').waitFor();
    await page.locator('.quick').getByLabel('Close').tap();
    await page.getByRole('button', { name: 'Desktop Workstation. Switch desktop' }).tap();
    await page.locator('button.desktop-option', { hasText: 'Laptop' }).tap();
    await page.getByRole('button', { name: 'Desktop Laptop. Switch desktop' }).waitFor();
    await find.tap();
    // The idle session is below the active-first shortcut limit, but remains searchable.
    await page.locator('.quick-row').first().getByText('Ship mobile relay').waitFor();
    if (await page.getByText('Clear recent').count()) throw new Error('previous desktop leaked recent destinations');
    await page.locator('.quick input[type=search]').fill('Refactor tmux launcher');
    await page.getByRole('button', { name: /^Refactor tmux launcher Idle/ }).waitFor();
  });

  await scenario('quick: pending attachments block switching but not inspection', 'route=conversation&session=s-idle', async page => {
    await page.locator('.composer input[type=file]:not([capture])').setInputFiles({
      name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('local notes'),
    });
    await page.locator('.composer').getByText('notes.txt').first().waitFor();
    await page.getByRole('button', { name: 'Find', exact: true }).tap();
    const quick = page.locator('dialog.quick');
    await quick.getByText('Send or remove attached files before switching sessions.').waitFor();
    if (await quick.getByRole('button', { name: /Ship mobile relay/ }).isEnabled()) throw new Error('could abandon uploads');
    await quick.getByText('Context usage', { exact: true }).tap();
    await page.locator('.ctx-head').waitFor();
  });

  const quickPermissions = smoke.gateway.permissions;
  try {
    smoke.gateway.permissions = { manage: false, control: false };
    await scenario('quick: read-only commands, offline navigation and recent opt-out', 'route=conversation&session=s-idle', async page => {
      await page.locator('.composer').waitFor();
      await page.keyboard.press('Control+Shift+k');
      const dialog = page.locator('dialog.quick');
      await dialog.getByText('Context usage', { exact: true }).waitFor();
      if (await dialog.getByText('Compact context', { exact: true }).count()) throw new Error('Control action available');
      smoke.disconnectDevices();
      await dialog.getByText('Offline', { exact: true }).waitFor();
      await dialog.getByRole('button', { name: 'Settings', exact: true }).first().tap();
      await dialog.getByText('Navigation', { exact: true }).tap();
      await page.getByRole('switch', { name: 'Remember recent destinations' }).tap();
      await page.getByRole('button', { name: 'Find', exact: true }).tap();
      await dialog.getByText('Shortcuts').waitFor();
      if (await dialog.getByText('Clear recent').count()) throw new Error('recent destinations persisted after opt-out');
    });
  } finally {
    smoke.gateway.permissions = quickPermissions;
  }

  await scenario('inbox: agent messages are not approvals and filters combine', 'route=inbox', async page => {
    await page.locator('.ib-priority').getByText('Free disk space').waitFor();
    await page.locator('.ib-agent code').getByText('320px').waitFor();
    if (await page.locator('.ib-priority').count() !== 1) throw new Error('agent message counted as a question');
    await page.locator('.ib-tabs').getByText('Agents', { exact: false }).tap();
    await page.getByRole('button', { name: 'Search inbox' }).tap();
    const search = page.getByRole('searchbox');
    await search.fill('header relay');
    await page.locator('.ib-agent').waitFor();
    await search.fill('provider');
    await page.getByText('No matching notifications').waitFor();
    await page.getByRole('button', { name: 'Reset filters' }).tap();
    await page.getByRole('button', { name: 'Inbox options' }).tap();
    await page.getByRole('combobox').selectOption({ label: '~/PersProject/OmpDeck' });
    if (await page.locator('.ib-entry').count() !== 2) throw new Error('unexpected project results');
    await page.getByRole('button', { name: 'Remove project filter' }).tap();
    await page.getByRole('button', { name: 'Notification settings' }).tap();
    await page.getByRole('switch', { name: 'Push notifications' }).waitFor();
  });

  await scenario('inbox: chronological and collapsible project views persist', 'route=inbox&theme=vector-light', async page => {
    await page.setViewportSize({ width: 320, height: 720 });
    await page.getByRole('button', { name: 'Inbox options' }).tap();
    await page.getByRole('dialog').getByText('Newest first').tap();
    await page.locator('.ib-entry').first().getByText('Ship mobile relay').waitFor();
    await page.getByRole('button', { name: 'Newest first' }).tap();
    await page.getByRole('dialog').getByText('By project').tap();
    const project = page.locator('.ib-project').first();
    await project.locator('summary').tap();
    await project.getByText('Ship mobile relay').waitFor({ state: 'hidden' });
    await page.reload();
    await page.getByRole('button', { name: 'By project' }).waitFor();
    await project.getByText('Ship mobile relay').waitFor();
  });

  const originalInbox = smoke.gateway.inbox;
  const inboxPermissions = smoke.gateway.permissions;
  try {
    await scenario('inbox: local calendar groups and offline controls', 'route=inbox', async page => {
      await page.locator('.ib-priority').waitFor();
      const midnight = await page.evaluate(() => new Date().setHours(0, 0, 0, 0));
      smoke.gateway.inbox = { ...originalInbox, entries: originalInbox.entries.map((entry, i) =>
        i === 2 || i === 3 ? { ...entry, at_unix_ms: midnight - (i === 2 ? 1 : 172800000) } : entry) };
      smoke.gateway.changed('inbox');
      await page.locator('.ib-day', { hasText: 'Yesterday' }).getByText('Refactor tmux launcher').waitFor();
      await page.locator('.ib-day', { hasText: 'Earlier' }).getByText('Flaky test hunt').waitFor();
      smoke.disconnectDevices();
      await page.getByText(/Offline: showing the last known state/).waitFor();
      if (await page.locator('.ib-priority').getByRole('button', { name: 'Dismiss', exact: true }).isEnabled()) throw new Error('offline dismissal enabled');
    });
    smoke.gateway.inbox = originalInbox;
    await scenario('inbox: hold, swipe, request history, filtered clear and pull to refresh', 'route=inbox', async (page, context) => {
      const cdp = await context.newCDPSession(page);
      const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', x = 0, y = 0) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [{ x, y }] });
      const agent = page.locator('.ib-agent .ib-open');
      await agent.waitFor();
      const box = await agent.boundingBox();
      if (!box) throw new Error('missing notification');
      const y = box.y + box.height / 2;
      const dialog = page.getByRole('dialog');
      await touch('touchStart', 170, y);
      await dialog.getByText('Show only this project').waitFor();
      await touch('touchEnd');
      await dialog.getByRole('button', { name: 'Close', exact: true }).tap();
      await touch('touchStart', 260, y);
      await touch('touchMove', 80, y);
      await touch('touchEnd');
      await agent.waitFor({ state: 'detached' });
      await page.locator('.toast', { hasText: 'Dismissed on desktop.' }).getByRole('button', { name: 'Dismiss' }).tap();
      await page.locator('.ib-requests').tap();
      await dialog.getByText('Dismiss “Ship mobile relay”').waitFor();
      await dialog.getByRole('button', { name: 'Close', exact: true }).tap();
      await page.locator('.ib-tabs').getByText(/Issues/).tap();
      await page.getByRole('button', { name: 'Inbox options' }).tap();
      await dialog.getByText('Clear all').tap();
      await dialog.getByText('4', { exact: true }).waitFor();
      await dialog.getByText('Cancel', { exact: true }).tap();
      await page.getByRole('button', { name: 'Inbox options' }).tap();
      await dialog.getByText('Clear all').tap();
      await dialog.getByRole('button', { name: 'Clear all' }).tap();
      await page.getByText('All caught up').waitFor();
      smoke.gateway.inbox = originalInbox;
      await touch('touchStart', 160, 300);
      await touch('touchMove', 160, 460);
      await touch('touchEnd');
      await agent.waitFor();
      await agent.tap();
      await page.locator('.chat-content').waitFor();
    });
    smoke.gateway.inbox = originalInbox;
    smoke.gateway.permissions = { control: false, manage: false };
    await scenario('inbox: read-only phone can inspect but not dismiss', 'route=inbox', async page => {
      const dismiss = page.getByRole('button', { name: 'Dismiss', exact: true });
      if (await dismiss.isEnabled()) throw new Error('enabled dismiss without Control');
      await page.getByRole('button', { name: 'Inbox options' }).tap();
      if (await page.getByRole('button', { name: 'Clear all' }).isEnabled()) throw new Error('enabled clear without Control');
      await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).tap();
      await page.locator('.ib-agent .ib-open').tap();
      await page.locator('.chat-content').waitFor();
      if (smoke.gateway.inbox !== originalInbox) throw new Error('read-only open wrote to desktop');
    });
  } finally {
    smoke.gateway.inbox = originalInbox;
    smoke.gateway.permissions = inboxPermissions;
  }

  await scenario('settings: search and apply a persistent phone theme on a legacy gateway', 'route=settings&gw=v1', async page => {
    await page.getByRole('button', { name: 'Search settings' }).tap();
    const search = page.getByRole('searchbox');
    await search.fill('light theme');
    await page.getByRole('button', { name: /Appearance/ }).tap();
    await page.getByRole('radio', { name: 'Vector Light' }).check();
    await page.locator('html[data-theme="vector-light"] .theme-example').waitFor();
    await page.getByRole('button', { name: 'Back', exact: true }).tap();
    // Smoke boot reads gw=v1 from the initial hash. Reloading the stripped URL selects the modern gateway.
    await page.getByText(/on the desktop to enable the disabled settings/).waitFor();
    if (await page.getByRole('button', { name: /Notifications/ }).isEnabled()) throw new Error('unsupported gateway enabled notifications');
    await page.reload();
    await page.locator('html[data-theme="vector-light"] .hub-row', { hasText: 'Vector Light' }).waitFor();
  });

  await scenario('settings: system appearance switches live and preserves a dark preference', 'route=settings&section=appearance', async page => {
    await page.emulateMedia({ colorScheme: 'dark' });
    await page.getByLabel('Color mode', { exact: true }).selectOption('System');
    await page.getByLabel('Dark theme', { exact: true }).selectOption('vector-amoled');
    await page.locator('html[data-theme="vector-amoled"]').waitFor();
    await page.emulateMedia({ colorScheme: 'light' });
    await page.locator('html[data-theme="vector-light"]').waitFor();
    await page.reload();
    await page.locator('html[data-theme="vector-light"] .theme-example').waitFor();
    await page.emulateMedia({ colorScheme: 'dark' });
    await page.locator('html[data-theme="vector-amoled"]').waitFor();
    await page.getByRole('radio', { name: 'Vector AMOLED' }).check();
    await page.emulateMedia({ colorScheme: 'light' });
    if (await page.getByLabel('Color mode', { exact: true }).inputValue() !== 'Manual') throw new Error('manual theme did not override system');
  });

  await scenario('settings: conversation defaults apply when opening a live chat', 'route=settings&section=conversation', async page => {
    await page.getByRole('switch', { name: 'Show session tabs' }).tap();
    await page.getByRole('switch', { name: 'Render Markdown' }).tap();
    await page.getByRole('switch', { name: 'Show model and effort picker' }).tap();
    await page.getByLabel('Message size', { exact: true }).selectOption('20');
    await page.getByLabel('Tool calls', { exact: true }).selectOption('Expanded');
    await page.getByRole('button', { name: 'Back', exact: true }).tap();
    await page.getByRole('navigation', { name: 'Main' }).getByRole('button', { name: /Sessions/ }).tap();
    await openSession(page, 'Ship mobile relay');
    const source = page.locator('.answer .message-source').first();
    await source.waitFor();
    if (await source.evaluate(node => getComputedStyle(node).fontSize) !== '20px') throw new Error('message size ignored');
    if (await page.locator('.session-tabs, .compose-model').count()) throw new Error('hidden controls still present');
    await page.locator('.work-line').first().tap();
    await page.locator('.tv-head[aria-expanded="true"]').first().waitFor();
  });

  await scenario('settings: startup defaults yield to explicit links and reloads', 'route=settings&section=navigation', async (page, context) => {
    await page.getByLabel('Start screen', { exact: true }).selectOption('Agents');
    await page.getByLabel('Default view', { exact: true }).selectOption('All sessions');
    await page.reload();
    await page.getByRole('heading', { name: 'Navigation', exact: true }).waitFor();
    const launch = await context.newPage();
    await launch.goto(smoke.url(''));
    await launch.locator('.agent-view', { hasText: 'All sessions' }).waitFor();
    await launch.close();
    const link = await context.newPage();
    await link.goto(smoke.url('route=conversation&session=s-convo'));
    await link.locator('.chat-content').waitFor();
    await link.close();
  });

  await scenario('settings: inspect the active desktop and copy its fingerprint', 'route=settings&desktops=2', async (page, context) => {
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
    await page.getByRole('button', { name: '2 desktops' }).tap();
    const expected = await page.locator('.desktop-fingerprint .mono').innerText();
    await page.getByRole('button', { name: 'Connection details' }).tap();
    await page.getByRole('button', { name: 'Copy desktop fingerprint' }).tap();
    await page.getByText('Desktop fingerprint copied.').waitFor();
    if (await page.evaluate(() => navigator.clipboard.readText()) !== expected) throw new Error('wrong desktop fingerprint');
    await page.getByRole('button', { name: 'Back', exact: true }).tap();
    await page.getByRole('button', { name: 'Pair another desktop' }).tap();
    await page.getByLabel('Pairing link').waitFor();
  });

  await scenario('settings: quota tile follows Usage colors through zero and both boundaries', 'route=settings&theme=vector-amoled', async page => {
    const gw = smoke.gateway;
    const colors = new Set<string>();
    try {
      for (const [remaining, tone] of [[0, 'danger'], [0.15, 'warn'], [0.4, 'ok']] as const) {
        gw.tightestRemaining = remaining;
        gw.changed('usage');
        const tile = page.locator(`.settings-tiles .quota-value.${tone}`, { hasText: `${remaining * 100}% left` });
        const color = await tile.evaluate(el => getComputedStyle(el).color);
        colors.add(color);
        if (!remaining) await page.screenshot({ path: join(OUT, 'usage-zero.png'), scale: 'css' });
        await tile.tap();
        const inner = await page.locator(`.usage-hero .hero-number.${tone}`).evaluate(el => getComputedStyle(el).color);
        if (inner !== color) throw new Error(`Quota ${tone}: ${color} vs ${inner}`);
        await page.getByRole('button', { name: 'Back', exact: true }).tap();
      }
      if (colors.size !== 3) throw new Error('Quota tones are not distinct');
    } finally {
      gw.tightestRemaining = undefined;
      gw.changed('usage');
    }
  });

  await scenario('settings: provider disclosure and daily activity', 'route=settings', async page => {
    await page.getByRole('button', { name: /Usage/ }).tap();
    const provider = page.locator('.provider-card').first();
    await provider.locator('.quota').first().waitFor();
    await provider.locator('summary').tap();
    await provider.locator('.quota').first().waitFor({ state: 'hidden' });
    await page.locator('.heat-cell').last().tap();
    await page.locator('.heat-pick').waitFor();
    await page.getByRole('button', { name: 'Refresh' }).tap();
    await page.getByText('Refreshing…', { exact: false }).waitFor();
  });

  await scenario('settings: review restore plans and cancel without applying', 'route=settings&section=backup', async page => {
    await page.setViewportSize({ width: 320, height: 720 });
    await page.getByRole('button', { name: 'Restore…' }).first().tap();
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('button', { name: 'Apply…' }).tap();
    await dialog.getByText('Restore and overwrite?').waitFor();
    await dialog.getByRole('button', { name: 'Cancel' }).tap();
    await dialog.getByRole('button', { name: 'Discard' }).tap();
    await dialog.waitFor({ state: 'detached' });
    await page.getByRole('button', { name: 'Back', exact: true }).tap();
    await page.locator('.hub-row', { hasText: 'Project sync' }).tap();
    await page.getByRole('button', { name: 'Restore…' }).first().tap();
    await dialog.getByRole('button', { name: 'A folder' }).waitFor();
    await dialog.getByRole('button', { name: 'Close', exact: true }).tap();
  });

  await scenario('settings: review an update without starting a job', 'route=settings', async page => {
    await page.locator('.settings-tiles button', { hasText: 'Updates' }).tap();
    await page.locator('.run-list button', { hasText: 'Update plugins' }).tap();
    const dialog = page.getByRole('dialog');
    await dialog.getByText('Run', { exact: true }).waitFor();
    await dialog.getByRole('button', { name: 'Cancel' }).tap();
    await dialog.waitFor({ state: 'detached' });
    await page.getByRole('heading', { name: 'Updates' }).waitFor();
  });

  await scenario('settings: agent capabilities, checkpoint cancellation and automatic checks', 'route=settings', async page => {
    const gw = smoke.gateway;
    await page.getByRole('button', { name: /Agent capabilities/ }).tap();
    await page.getByRole('switch', { name: 'Automatic checkpoints' }).tap();
    await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).tap();
    await page.getByRole('switch', { name: 'Fan out tasks' }).tap();
    await page.getByRole('switch', { name: 'Fan out tasks', checked: false }).waitFor();
    if (gw.workspaceFlags.has('fan_out') || !gw.workspaceFlags.has('checkpoints')) throw new Error('wrong agent change');
    await page.getByRole('switch', { name: 'Fan out tasks' }).tap();
    await page.getByRole('switch', { name: 'Fan out tasks', checked: true }).waitFor();
    await page.getByRole('button', { name: 'Back', exact: true }).tap();
    await page.locator('.settings-tiles button', { hasText: 'Updates' }).tap();
    for (const name of ['Check for omp updates', 'Check for OmpDeck updates']) {
      await page.getByRole('switch', { name, exact: true }).tap();
      await page.getByRole('switch', { name, checked: false, exact: true }).waitFor();
      await page.getByRole('switch', { name, exact: true }).tap();
      await page.getByRole('switch', { name, checked: true, exact: true }).waitFor();
    }
  });

  await scenario('settings: memory limits and independent schedules', 'route=settings&section=memory', async page => {
    await page.setViewportSize({ width: 320, height: 720 });
    const profile = page.getByLabel('Memory profile');
    await profile.selectOption('custom');
    const timer = page.getByLabel('Park detached sessions', { exact: true });
    await timer.fill('29');
    const save = page.getByRole('button', { name: 'Save', exact: true });
    if (await save.isEnabled()) throw new Error('invalid parking interval accepted');
    await timer.fill('600');
    await save.tap();
    await page.getByText('10 min', { exact: true }).waitFor();
    await profile.selectOption('inherit');
    await page.getByRole('switch', { name: 'Park idle detached sessions' }).waitFor();
    await profile.selectOption('custom');
    if (await timer.inputValue() !== '600') throw new Error('custom value lost');
    await timer.fill('300');
    await save.tap();
    await save.waitFor({ state: 'detached' });
    await profile.selectOption('balanced');
    await timer.waitFor({ state: 'detached' });
    for (const [section, label, next, original] of [
      ['Google Drive backup', 'Backup schedule', 'ten_minutes', 'daily'],
      ['Project sync', 'Project sync schedule', 'off', 'hourly'],
    ] as const) {
      await page.getByRole('button', { name: 'Back', exact: true }).tap();
      await page.locator('.hub-row', { hasText: section }).tap();
      const schedule = page.getByLabel(label, { exact: true });
      await schedule.selectOption(next);
      await schedule.locator(`option[value="${next}"]:checked`).waitFor({ state: 'attached' });
      if (label === 'Backup schedule' ? smoke.gateway.syncInterval !== 'hourly' : smoke.gateway.backupInterval !== 'daily') throw new Error('other schedule changed');
      await schedule.selectOption(original);
      await schedule.locator(`option[value="${original}"]:checked`).waitFor({ state: 'attached' });
    }
  });

  try {
    smoke.gateway.workspaceSupported = false;
    await scenario('settings: older s4 desktops retain read-only schedules', 'route=settings&section=backup', async page => {
      await page.getByText('Daily', { exact: true }).waitFor();
      if (await page.getByLabel('Backup schedule').count()) throw new Error('old gateway received schedule controls');
      await page.getByRole('button', { name: 'Back', exact: true }).tap();
      if (await page.locator('.hub-row', { hasText: 'Agent capabilities' }).count()) throw new Error('unsupported workspace controls');
    });
  } finally {
    smoke.gateway.workspaceSupported = true;
  }

  await scenario('admin: quota limits, saved values and gateway ping', 'route=settings', async page => {
    await page.setViewportSize({ width: 320, height: 720 });
    await page.getByRole('button', { name: /Attachment storage/ }).tap();
    const quota = page.getByLabel('Quota per phone');
    const save = page.getByRole('button', { name: 'Save', exact: true });
    for (const value of ['0', '101', '1.5']) {
      await quota.fill(value);
      if (await save.isEnabled()) throw new Error('invalid quota enabled');
    }
    await quota.fill('12');
    await save.tap();
    await page.getByText('12 GiB', { exact: true }).waitFor();
    await quota.fill('5');
    await save.tap();
    await page.getByText('5 GiB', { exact: true }).waitFor();
    await page.getByRole('button', { name: 'Back', exact: true }).tap();
    await page.getByRole('button', { name: 'Connection details' }).tap();
    await page.getByRole('button', { name: 'Ping gateway' }).tap();
    await page.getByText('Last round trip').waitFor();
  });

  await scenario('admin: destination confirmation and stale cancellation', 'route=settings&section=backup', async page => {
    const gw = smoke.gateway;
    const original = gw.backupDestination;
    try {
      const button = page.getByRole('button', { name: 'Use saved server' });
      const dialog = page.getByRole('dialog');
      await button.tap();
      await dialog.getByRole('button', { name: 'Cancel' }).tap();
      if (gw.backupDestination.kind !== 'drive') throw new Error('cancel changed destination');
      await button.tap();
      await dialog.getByRole('button', { name: 'Switch', exact: true }).tap();
      await page.getByRole('button', { name: 'Use Google Drive' }).waitFor();
      if (gw.backupDestination.label !== 'sftp://vault.example') throw new Error('wrong server');
      gw.job = { id: 'one', label: 'Project backup', started_unix_ms: Date.now(), cancellable: true, cancelling: false };
      gw.changed('admin');
      const cancel = page.getByRole('button', { name: 'Cancel job' });
      await cancel.tap();
      await dialog.waitFor();
      gw.job = { ...gw.job, id: 'two', label: 'New job' };
      gw.changed('admin');
      await dialog.waitFor({ state: 'detached' });
      await cancel.tap();
      await dialog.getByRole('button', { name: 'Stop job' }).tap();
      await cancel.waitFor({ state: 'detached' });
      if (gw.job !== null) throw new Error('job not cancelled');
    } finally {
      gw.job = null;
      gw.backupDestination = original;
    }
  });

  try {
    smoke.gateway.adminSupported = false;
    await scenario('admin: workspace-only gateway keeps the old controls', 'route=settings&section=notifications', async page => {
      await page.getByRole('switch', { name: 'A session ends' }).waitFor();
      if (await page.getByText('Send test from desktop').count()) throw new Error('unsupported push test offered');
      await page.getByRole('button', { name: 'Back', exact: true }).tap();
      await page.getByText('Agent capabilities').waitFor();
      if (await page.getByText('Attachment storage').count()) throw new Error('unsupported quota offered');
    });
  } finally {
    smoke.gateway.adminSupported = true;
  }

  const savedPermissions = smoke.gateway.permissions;
  try {
    smoke.gateway.permissions = { control: false, manage: false };
    await scenario('admin: diagnostics without write access', 'route=settings&section=storage', async page => {
      if (await page.getByLabel('Quota per phone').isEnabled()) throw new Error('quota editable without Manage');
      await page.getByRole('button', { name: 'Back', exact: true }).tap();
      await page.locator('.hub-row', { hasText: 'Google Drive backup' }).tap();
      if (await page.getByRole('button', { name: 'Use saved server' }).isEnabled()) throw new Error('destination editable without Manage');
    });
    await scenario('settings: workspace policy is read-only without Manage', 'route=settings&section=capabilities', async page => {
      await page.getByRole('switch', { name: 'Open sessions' }).waitFor();
      if (await page.locator('[role=switch]:enabled').count()) throw new Error('view-only phone can change tools');
      await page.getByRole('button', { name: 'Back', exact: true }).tap();
      await page.getByRole('button', { name: /Memory management/ }).tap();
      if (await page.getByLabel('Memory profile').isEnabled()) throw new Error('view-only phone can change memory policy');
    });
    await scenario('settings: filter modified omp keys without granting write access', 'route=settings&section=omp', async page => {
      await page.locator('.omp-key', { hasText: 'maxTokens' }).waitFor();
      await page.getByRole('button', { name: /Modified / }).tap();
      await page.getByRole('searchbox').fill('Model');
      await page.locator('.omp-key', { hasText: 'defaultModel' }).waitFor();
      if (await page.locator('.omp-row:not(.modified)').count()) throw new Error('unchanged keys survived modified filter');
      if (await page.locator('.omp-row :is(select, input, button):enabled').count()) throw new Error('view-only phone can edit settings');
    });
  } finally {
    smoke.gateway.permissions = savedPermissions;
  }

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

  await scenario('settings: pair a second desktop, switch between both', 'route=sessions', async (page) => {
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
    await page.getByRole('button', { name: '2 desktops' }).click();
    await page.locator('button.desktop-row', { hasText: 'Laptop' }).click();
    await chip(page, 'Laptop').waitFor();
    await gatewayConnections(page, { first: 0, second: 1 });
  });

  await scenario('settings: a screen is not carried over to the other desktop', 'route=sessions&desktops=2', async (page) => {
    await chip(page, 'Workstation').waitFor();
    await openSession(page, 'Refactor tmux launcher');
    await page.getByLabel('Message').fill('draft for the workstation');
    // A conversation is a pushed screen without the desktop chip: go back, then switch from Settings.
    await page.getByRole('button', { name: 'Back', exact: true }).click();
    await page.getByRole('navigation', { name: 'Main' }).getByRole('button', { name: /Settings/ }).click();
    await page.getByRole('button', { name: '2 desktops' }).click();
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
      const flag = (name: string) => page.getByRole('switch', { name, exact: true });
      await flag('A session needs attention').click();
      await page.getByRole('switch', { name: 'A session needs attention', checked: false }).waitFor();
      if (!await flag('An agent sends a message').isChecked()) throw new Error('approval preference disabled agent messages');
      await flag('Show agent message titles').click();
      await page.getByRole('switch', { name: 'Show agent message titles', checked: true }).waitFor();
      if (await flag('Show session titles').isChecked()) throw new Error('agent title setting leaked to other alerts');
      await page.getByRole('button', { name: 'Send test from desktop' }).click();
      await page.getByText(/Test queued on desktop/).waitFor();
      let found = await scopes();
      const subscribed = found.filter((entry) => entry.subscribed).map((entry) => entry.scope);
      if (subscribed.length !== 1 || subscribed[0] !== `/d/${smoke.first.id}/`) throw new Error(`after enabling push for the Workstation: ${JSON.stringify(found)}`);

      // The Laptop is its own desktop: not subscribed until its own switch is turned on.
      await page.getByRole('button', { name: 'Back', exact: true }).click();
      await page.getByRole('button', { name: '2 desktops' }).click();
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
  const beforeSpeakers = gw.extraItems.get(treeSession);
  gw.extraItems.set(treeSession, [
    { type: 'user', text: 'Check the installer.', from_agent: true, at_unix_ms: null },
    { type: 'user', text: `Verify the artifact at \`dist/${'long-path-'.repeat(8)}app.apk\`.`, from_agent: false, at_unix_ms: null },
    { type: 'assistant', text: 'All checks passed. What would you like to do next?', model: 'deepseek-v4-flash', at_unix_ms: gw.t0 },
    { type: 'user', text: 'Where is the **release** link?', from_agent: false, at_unix_ms: null },
    { type: 'assistant', text: 'Open **Releases** and select the latest version. The APK is under Assets.', model: 'deepseek-v4-flash', at_unix_ms: gw.t0 },
  ]);
  for (const theme of ['vector-amoled', 'vector', 'vector-light']) {
    await scenario(`speakers: outgoing messages stay distinct in ${theme}`, `${treeConversation}&theme=${theme}`, async page => {
      await page.setViewportSize({ width: 360, height: 780 });
      const list = page.locator('.transcript-list');
      const mine = list.locator(':scope > .user:not(.from-agent)').last();
      await mine.locator('strong', { hasText: 'release' }).waitFor();
      await list.locator('.from-agent .speaker', { hasText: 'From agent' }).waitFor();
      await page.locator(`html[data-theme="${theme}"]`).waitFor();
      const check = async () => {
        const distinct = await list.evaluate(root => {
          const own = root.querySelectorAll(':scope > .user:not(.from-agent)');
          const agent = root.querySelector(':scope > .from-agent')!;
          const reply = root.querySelector(':scope > .turn')!;
          const bounds = root.getBoundingClientRect();
          return getComputedStyle(agent).backgroundColor === getComputedStyle(reply).backgroundColor &&
            [...own].every(node => {
              const rect = node.getBoundingClientRect();
              return rect.left > reply.getBoundingClientRect().left + 8 && Math.abs(rect.right - bounds.right) < 2 &&
                getComputedStyle(node).backgroundColor !== getComputedStyle(reply).backgroundColor &&
                node.scrollWidth <= node.clientWidth + 1;
            });
        });
        if (!distinct) throw new Error('User message lost its outgoing alignment, background or wrapping');
      };
      await check();
      await page.screenshot({ path: join(OUT, `speakers-${theme}.png`) });
      await page.setViewportSize({ width: 320, height: 680 });
      await check();
    });
  }
  if (beforeSpeakers) gw.extraItems.set(treeSession, beforeSpeakers);
  else gw.extraItems.delete(treeSession);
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
      await page.getByRole('button', { name: 'Agent views' }).tap();
      await page.getByRole('dialog').getByText('All sessions').tap();
      await page.getByRole('button', { name: `Inspect ${treeTitle}` }).tap();
      await page.locator('.parent-card').getByText(treeTitle).waitFor();
      await page.getByLabel('Session details').tap();
      const card = page.getByRole('dialog');
      const button = card.getByRole('button', { name: /Latest reply/ });
      await button.tap();
      await card.locator('.session-prose .prose').waitFor();
      await button.tap();
      await card.locator('.session-prose').waitFor({ state: 'detached' });
      await card.locator('.prose-inline strong', { hasText: '14 tests' }).waitFor();
      await card.locator('.prose-inline code', { hasText: 'clippy' }).waitFor();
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
        // This controller has no history row and isn't the selected running card.
        await page.getByRole('button', { name: 'Find sessions' }).click();
        await page.getByRole('searchbox', { name: 'Search sessions' }).fill('Replacement session');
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
    await scenario('images: assistant and out:// reply previews in place, pinch to zoom, Markdown and code untouched', imagesConversation, async (page, context) => {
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

      // Tap to enlarge, also at another app scale: pinch and double tap zoom at the fingers, a finger pans.
      const viewer = page.getByRole('dialog', { name: 'Image preview' });
      const picture = viewer.locator('img');
      const box = () => picture.evaluate((node) => {
        const { x, y, width, height } = node.getBoundingClientRect();
        return { x, y, width, height };
      });
      const cdp = await context.newCDPSession(page);
      const tools = async (width: number) => {
        await page.setViewportSize({ width, height: 844 });
        await page.waitForFunction((value) => innerWidth === value, width);
        await page.screenshot({ path: join(OUT, `reply-image-viewer-${width}.png`) });
        if (!await viewer.evaluate((node) => [...node.querySelectorAll('button')].every((button) => button.getBoundingClientRect().right <= innerWidth))) {
          throw new Error(`a viewer button is cut off at ${width} px`);
        }
      };
      const touch = (type: 'touchStart' | 'touchMove' | 'touchEnd', ...points: [number, number][]) =>
        cdp.send('Input.dispatchTouchEvent', { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
      for (const scale of ['1.3', '1']) {
        await page.evaluate((value) => document.documentElement.style.setProperty('--phone-scale', value), scale);
        await first.locator('button.img-thumb').click();
        await picture.evaluate((node) => (node as HTMLImageElement).decode());
        if ((await picture.getAttribute('alt')) !== imagesAlt) throw new Error('the viewer image lacks the alt');
        await tools(320);
        await tools(390);
        const whole = await box();
        const { width: across } = page.viewportSize()!;
        if (whole.x < -1 || whole.x + whole.width > across + 1) throw new Error(`the image starts cut off: ${JSON.stringify(whole)}`);
        const [cx, cy] = [whole.x + whole.width * 0.6, whole.y + whole.height * 0.4];
        /** Where in the image the fingers are. */
        const held = (at: typeof whole, x = cx, y = cy) => [(x - at.x) / at.width, (y - at.y) / at.height] as const;
        const same = (a: readonly number[], b: readonly number[]) => a.every((value, i) => Math.abs(value - b[i]!) < 0.01);

        await touch('touchStart', [cx - 30, cy], [cx + 30, cy]);
        await touch('touchMove', [cx - 90, cy], [cx + 90, cy]);
        await touch('touchEnd');
        const close = await box();
        if (Math.abs(close.width / whole.width - 3) > 0.1) throw new Error(`pinch zoomed ${close.width / whole.width}×, not 3×, at scale ${scale}`);
        if (!same(held(close), held(whole))) throw new Error(`pinch moved the image under the fingers at scale ${scale}`);
        await touch('touchStart', [cx, cy]);
        await touch('touchMove', [cx - 40, cy + 30]);
        await touch('touchEnd');
        const moved = await box();
        if (Math.abs(moved.x - close.x + 40) > 1 || Math.abs(moved.y - close.y - 30) > 1) throw new Error(`the image did not follow the finger at scale ${scale}`);
        if (scale === '1') await page.screenshot({ path: join(OUT, 'reply-image-zoom.png') });

        // The picture turns with the phone without losing the detail.
        await page.setViewportSize({ width: 844, height: 390 });
        await page.waitForFunction(() => innerWidth === 844);
        if (Math.abs((await box()).width - close.width) > 1) throw new Error('turning the phone reset the zoom');
        await page.setViewportSize({ width: 390, height: 844 });
        await page.waitForFunction(() => innerWidth === 390);

        await viewer.getByText('Fit').tap();
        if (Math.abs((await box()).width - whole.width) > 1) throw new Error('fit did not show the whole image');
        const [x, y] = [whole.x + whole.width * 0.3, whole.y + whole.height * 0.55];
        await page.touchscreen.tap(x, y);
        await page.touchscreen.tap(x, y);
        const near = await box();
        if (near.width < whole.width * 2) throw new Error('a double tap did not zoom in');
        if (!same(held(near, x, y), held(whole, x, y))) throw new Error('a double tap moved the image under the finger');
        await page.touchscreen.tap(x, y);
        await page.touchscreen.tap(x, y);
        if (Math.abs((await box()).width - whole.width) > 1) throw new Error('a second double tap did not zoom out');
        await viewer.getByText('Actual size').tap();
        const pixels = await picture.evaluate((node) => (node as HTMLImageElement).naturalWidth / devicePixelRatio);
        if (Math.abs((await box()).width - pixels) > 1) throw new Error('actual size is not a pixel per screen pixel');
        await viewer.getByText('Fit').tap();

        // A tap beside the image closes the viewer and nothing behind it is tapped.
        if (scale === '1') await viewer.getByRole('button', { name: 'Close preview' }).tap();
        else await page.touchscreen.tap(across / 2, 800);
        await viewer.waitFor({ state: 'detached' });
        await page.waitForTimeout(400);
        if (await page.locator('dialog[open]').count()) throw new Error('the closing tap went through the viewer');
      }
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
            const viewer = page.getByRole('dialog', { name: 'Image preview' });
            await viewer.getByRole('img', { name: 'External Markdown' }).waitFor();
            await viewer.getByRole('button', { name: 'Close preview' }).click();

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

  await scenario('focus: bundled title icons render in the hero and monospace tabs', 'route=sessions&theme=vector-amoled', async (page, context) => {
    const original = gw.liveSessions().find(s => s.session === 's-convo')!;
    const previous = gw.liveOverrides.get('s-convo');
    const title = '\u{f05b6} \uf120 WRAP: mobile release';
    const cdp = await context.newCDPSession(page);
    await cdp.send('DOM.enable');
    await cdp.send('CSS.enable');
    const checkIcons = async (selector: string) => {
      await page.locator(selector).filter({ hasText: title }).waitFor();
      await page.evaluate(async () => { await document.fonts.ready; });
      const { root } = await cdp.send('DOM.getDocument');
      const { nodeId } = await cdp.send('DOM.querySelector', { nodeId: root.nodeId, selector });
      const { fonts } = await cdp.send('CSS.getPlatformFontsForNode', { nodeId });
      const symbols = fonts.find(font => font.familyName === 'OmpDeck Symbols' && font.isCustomFont);
      if (symbols?.glyphCount !== 2) throw new Error(`Expected exactly two bundled icons in ${selector}: ${JSON.stringify(fonts)}`);
    };
    try {
      gw.liveOverrides.set('s-convo', { ...original, title });
      gw.changed('live');
      await checkIcons('.focus-open strong');
      await page.screenshot({ path: join(OUT, 'title-icons.png') });
      await page.locator('.focus-open').tap();
      await checkIcons('.session-tabs [aria-current]');
    } finally {
      if (previous) gw.liveOverrides.set('s-convo', previous);
      else gw.liveOverrides.delete('s-convo');
      gw.changed('live');
    }
  });

  gw.holdRunning = true;
  try {
    await scenario('draft: live tab order follows late recency without switching conversations', 'route=conversation&session=s-convo&theme=vector-amoled', async page => {
      const tabs = page.locator('.session-tabs > *');
      await tabs.first().locator('.busy').waitFor();
      gw.runningRecency.set('s-idle', gw.t0);
      gw.runningRecency.set('s-ui-input', gw.t0 - 10);
      gw.runningRecency.set('s-convo', gw.t0 - 20);
      gw.holdRunning = false;
      gw.changed('running');
      await page.locator('.session-tabs > :first-child', { hasText: 'Tag the release' }).locator('.focus-alert').waitFor();
      await page.locator('.session-tabs > [aria-current]:nth-child(2)', { hasText: 'Ship mobile relay' }).locator('.busy').waitFor();
      await page.locator('.session-tabs > :last-child', { hasText: 'Refactor tmux launcher' }).locator('.dot').waitFor();
      await page.screenshot({ path: join(OUT, 'ranked-tabs.png'), scale: 'css' });
      const peer = gw.liveSessions().find(s => s.session === 's-ui-input')!;
      gw.liveOverrides.set('s-ui-input', { ...peer, busy: true, status: { state: 'busy' }, activity: 'busy', pending_ui: [] });
      gw.changed('live');
      await tabs.first().locator('.busy').waitFor();
      gw.runningRecency.set('s-convo', gw.t0);
      gw.changed('running');
      // Navigate away and back after the recency reversal: both busy tabs must keep their slots.
      await tabs.first().tap();
      await page.locator('.session-tabs > [aria-current]', { hasText: 'Tag the release' }).waitFor();
      await page.getByRole('navigation', { name: 'Open sessions' }).getByRole('button', { name: 'Ship mobile relay' }).tap();
      const current = page.locator('.session-tabs > [aria-current]:nth-child(2)', { hasText: 'Ship mobile relay' });
      await current.waitFor();
      if (!await current.evaluate(el => {
        const rect = el.getBoundingClientRect();
        return rect.left >= 0 && rect.right <= innerWidth + 1;
      })) throw new Error('Selected tab scrolled out of view after reordering');
      await page.screenshot({ path: join(OUT, 'steady-tabs.png'), scale: 'css' });
      gw.liveOverrides.set('s-ui-input', { ...peer, busy: false, status: { state: 'idle' }, activity: 'idle', pending_ui: [] });
      gw.changed('live');
      await page.locator('.session-tabs > [aria-current]:first-child', { hasText: 'Ship mobile relay' }).waitFor();
    });
  } finally {
    gw.liveOverrides.delete('s-ui-input');
    gw.holdRunning = false;
    gw.runningRecency.clear();
  }

  for (const route of ['sessions', 'agents']) {
    gw.holdRunning = true;
    try {
      await scenario(`${route === 'agents' ? 'agents' : 'focus'}: late recency ranks the hero and list without losing a swipe`, `route=${route}`, async page => {
        const card = page.locator('.focus-open');
        await card.getByText('Ship mobile relay').waitFor();
        gw.runningRecency.set('s-ui-input', gw.t0 - 10);
        gw.runningRecency.set('s-convo', gw.t0 - 20);
        gw.runningRecency.set('s-idle', gw.t0);
        gw.holdRunning = false;
        gw.changed('running');
        await card.getByText('Tag the release').waitFor();
        if (route === 'sessions') {
          await page.getByRole('button', { name: 'Recents' }).tap();
          await page.locator('.focus-list .session').first().getByText('Tag the release').waitFor();
        }
        await page.screenshot({ path: join(OUT, `${route}-ranked.png`), scale: 'css' });
        await page.getByRole('button', { name: 'Next running session' }).tap();
        await card.getByText('Ship mobile relay').waitFor();
        gw.runningRecency.set('s-ui-select', gw.t0);
        gw.changed('running');
        await page.locator('.focus-pager').getByText(/^2 \//).waitFor();
        await card.getByText('Ship mobile relay').waitFor();
        if (route === 'sessions') {
          await card.tap();
          await page.locator('.session-tabs > [aria-current]:nth-child(2)', { hasText: 'Ship mobile relay' }).waitFor();
          await page.getByRole('button', { name: 'Back', exact: true }).tap();
          await page.locator('.focus-list .session').first().getByText('Tag the release').waitFor();
        }
        if (route === 'agents') {
          await page.getByRole('button', { name: 'Agent views' }).tap();
          await page.getByRole('dialog').getByText('All sessions').tap();
          const groups = page.locator('.agent-parent-row');
          await groups.first().getByText('Tag the release').waitFor();
          await groups.last().getByText('Refactor tmux launcher').waitFor();
        }
      });
    } finally {
      gw.holdRunning = false;
      gw.runningRecency.clear();
    }
  }

  await scenario('focus: complete history, late projects and search across multiple wire pages', 'route=sessions&theme=vector-amoled', async page => {
    const source = gw.feedValue({ feed: 'session_index', offset: 0 });
    if (source?.feed !== 'session_index') throw Error('no session index');
    const entry = (i: number, project: string, title: string): api.SessionIndexEntry => ({
      project, display: `~/projects/${project}`, worktree: false, model: null,
      session: { id: `saved-${i}`, title, first_prompt: null, modified_unix_ms: gw.t0 - i * 60000 },
    });
    try {
      gw.sessionIndexPage = 157;
      gw.sessionIndex = [...source.entries,
        ...Array.from({ length: 501 }, (_, i) => entry(i, 'busy-repo', `Local work ${i}`)),
        ...Array.from({ length: 10 }, (_, i) => entry(600 + i, `archive-${i}`, `Older project ${i}`))];
      gw.changed('session_index');
      const views = page.locator('.explorer-tabs');
      await views.getByText('Recents').tap();
      await page.locator('.focus-list .more-row').waitFor();
      await page.getByRole('button', { name: 'Find sessions' }).tap();
      const search = page.getByRole('searchbox');
      await search.fill('Older project 9');
      await page.locator('.focus-list .session').getByText('Older project 9').waitFor();
      await views.getByText('Projects').tap();
      await page.locator('.project .session').getByText('Older project 9').waitFor();
      await search.fill('Local work 500');
      await page.locator('.project .session').getByText('Local work 500').waitFor();
      await page.screenshot({ path: join(OUT, 'deep-project.png'), scale: 'css' });
      await search.fill('Local work');
      const more = page.locator('.project .more-row');
      for (let i = 20; i < 501; i += 40) await more.tap();
      await page.locator('.project .session').getByText('Local work 500').waitFor();
      if (await page.locator('.project .session').count() !== 501) throw Error('incomplete project');
      await views.getByText('Recents').tap();
      await search.fill('Older project 9');
      gw.sessionIndex = [...gw.sessionIndex.slice(0, -1), entry(901, 'archive-9', 'Replacement title')];
      gw.changed('session_index');
      await page.locator('.focus-list .session').waitFor({ state: 'detached' });
      await search.fill('Replacement title');
      await page.locator('.focus-list .session').getByText('Replacement title').waitFor();
    } finally {
      gw.sessionIndex = null;
      gw.sessionIndexPage = 500;
      gw.changed('session_index');
    }
  });

  await scenario('focus: running card follows work, attention and idle without a swipe', 'route=sessions&theme=vector-amoled', async page => {
    const original = gw.liveSessions().find(s => s.session === 's-convo')!;
    const previous = gw.liveOverrides.get('s-convo');
    const status = page.locator('.focus-card .focus-status');
    const ring = status.locator('.busy');
    try {
      await ring.waitFor();
      if (!await ring.evaluate(el => el.getAnimations().some(a => a.playState === 'running'))) throw new Error('working ring is static');
      await page.screenshot({ path: join(OUT, 'hero-working.png') });
      await page.emulateMedia({ reducedMotion: 'reduce' });
      if (await ring.evaluate(el => el.getAnimations().length)) throw new Error('working ring ignores reduced motion');
      gw.liveOverrides.set('s-convo', { ...original, status: { state: 'attention' }, activity: 'attention' });
      gw.changed('live');
      await status.locator('.focus-alert').waitFor();
      await page.screenshot({ path: join(OUT, 'hero-attention.png') });
      gw.liveOverrides.set('s-convo', { ...original, busy: false, status: { state: 'idle' }, activity: 'idle' });
      gw.changed('live');
      await status.filter({ hasText: 'Idle' }).locator('.dot').waitFor();
      await page.locator('.focus-card').getByText('Ship mobile relay').waitFor();
      await page.screenshot({ path: join(OUT, 'hero-idle.png') });
    } finally {
      if (previous) gw.liveOverrides.set('s-convo', previous);
      else gw.liveOverrides.delete('s-convo');
      gw.changed('live');
    }
  });

  await scenario('focus: swipe one card, keep it through navigation, filter and restore the explorer', 'route=sessions', async (page, context) => {
    await page.setViewportSize({ width: 320, height: 720 });
    const card = page.locator('.focus-open');
    const deck = page.getByRole('region', { name: 'Running sessions' });
    const button = (name: string) => page.getByRole('button', { name, exact: true });
    const shown = async (title: string) => card.getByText(title, { exact: true }).waitFor();
    await shown('Ship mobile relay');
    await deck.getByText('1 / 10').waitFor();
    if (await deck.locator('.focus-dots i').count() !== 5) throw new Error('pagination dots not bounded');
    const cdp = await context.newCDPSession(page);
    const swipe = async (dx: number, dy: number) => {
      const box = await deck.locator('.focus-card').boundingBox();
      if (!box) throw new Error('running session not visible');
      const x = box.x + box.width / 2 - dx / 2;
      const y = box.y + box.height / 2;
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] });
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: x + dx, y: y + dy }] });
      await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    };
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await button('Next running session').tap();
    await shown('Cut the 0.10 release');
    if (await card.evaluate(element => element.getAnimations({ subtree: true }).length)) throw new Error('animated despite reduced motion');
    await card.tap();
    await page.locator('.composer').waitFor();
    await button('Back').tap();
    await shown('Cut the 0.10 release');
    await button('Previous running session').tap();
    await shown('Ship mobile relay');
    await button('Recents').tap();
    await page.locator('.focus-list .session').first().waitFor();
    await button('Find sessions').tap();
    await page.getByRole('searchbox').fill('tmux launcher');
    await page.locator('.focus-list').getByText('Refactor tmux launcher', { exact: true }).waitFor();
    if (await page.locator('.focus-list .session').count() !== 1) throw new Error('unrelated search results');
    await button('Close search').tap();
    await page.reload();
    await page.locator('.explorer-tabs [aria-pressed=true]').filter({ hasText: 'Recents' }).waitFor();
    await shown('Ship mobile relay');
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await swipe(-210, 3);
    await deck.getByText('2 / 10').waitFor();
    await shown('Cut the 0.10 release');
    await swipe(190, 2);
    await shown('Ship mobile relay');
    await swipe(2, -100);
    await page.waitForFunction(() => (document.querySelector('.sessions-home .body')?.scrollTop ?? 0) > 0);
    await shown('Ship mobile relay');
  });

  await scenario('focus: attention clears, creation and exits keep a valid card', 'route=sessions&theme=vector-light', async page => {
    const card = page.locator('.focus-open');
    const pager = page.locator('.focus-pager');
    const views = page.getByRole('group', { name: 'Session views' });
    const attention = views.getByRole('button', { name: /Attention/ });
    const before = new Map(gw.liveOverrides);
    const live = gw.liveSessions();
    const unmapped = fixtures.running(gw.t0).sessions.find(row => !row.sessions.length)!;
    try {
      await pager.getByText('1 / 10').waitFor();
      await views.getByText('Recents').tap();
      await attention.tap();
      await page.locator('.focus-list').getByText('Cut the 0.10 release').waitFor();
      for (const entry of live) {
        if (entry.status.state === 'attention') gw.liveOverrides.set(entry.session!, { ...entry, pending_ui: [], activity: 'idle', status: { state: 'idle' } });
      }
      gw.changed('live');
      await attention.waitFor({ state: 'detached' });
      await views.locator('[aria-pressed=true]').filter({ hasText: 'Recents' }).waitFor();
      const exit = (entry: api.LiveSession) => gw.liveOverrides.set(entry.session!, { ...entry, status: { state: 'exited', clean: true } });
      gw.killed.add(unmapped.id);
      for (const entry of live) if (entry.session !== 's-idle') exit(entry);
      gw.changed('live', 'running');
      await card.getByText('Refactor tmux launcher').waitFor();
      await pager.waitFor({ state: 'detached' });
      gw.liveOverrides.delete('s-convo');
      gw.changed('live');
      await pager.getByText('2 / 2').waitFor();
      await card.getByText('Refactor tmux launcher').waitFor();
      exit(live.find(entry => entry.session === 's-idle')!);
      gw.changed('live');
      await card.getByText('Ship mobile relay').waitFor();
      exit(live.find(entry => entry.session === 's-convo')!);
      gw.changed('live');
      await card.waitFor({ state: 'detached' });
      await views.getByText('Projects').tap();
      await page.getByRole('button', { name: 'Session tools' }).tap();
      await page.getByRole('button', { name: 'Select sessions' }).tap();
      await page.locator('.project .row-main').first().tap();
      await page.getByText('1 selected').waitFor();
    } finally {
      gw.liveOverrides.clear();
      for (const [id, entry] of before) gw.liveOverrides.set(id, entry);
      gw.killed.delete(unmapped.id);
      gw.changed('live', 'running');
    }
  });

  await scenario('focus: bookmark a session: it leads its project, removing it restores the order', 'route=sessions', async (page) => {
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
    await page.getByRole('button', { name: 'Bookmarks', exact: true }).click();
    await page.locator('.focus-list').getByText('Theme mockups round 3', { exact: true }).waitFor();
    await page.getByRole('button', { name: 'Projects', exact: true }).click();

    await project.getByRole('button', { name: 'Actions for Theme mockups round 3' }).click();
    await page.getByRole('button', { name: /^Remove bookmark\b/ }).waitFor();
    await page.screenshot({ path: join(OUT, 'bookmarks-actions.png') });
    await page.getByRole('button', { name: /^Remove bookmark\b/ }).click();
    await project.locator('.bookmark-mark').first().waitFor({ state: 'detached' });
    if ((await titles())[0] === 'Theme mockups round 3') throw new Error('still leads its project after the removal');
  });

  await scenario('focus: session manager keeps working peers steady during updates', 'route=manager', async page => {
    const cards = page.locator('.inv-card');
    await cards.first().getByText('Ship mobile relay').waitFor();
    try {
      gw.runningRecency.set('s-ui-select', gw.t0);
      gw.changed('running');
      await page.getByLabel('Sort by').selectOption('size');
      await page.getByLabel('Sort by').selectOption('activity');
      await cards.first().getByText('Ship mobile relay').waitFor();
      await cards.nth(1).getByText('Cut the 0.10 release').waitFor();
    } finally {
      gw.runningRecency.clear();
    }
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

  if (!group || group === 'work') {
    const session = 's-convo';
    const conversation = `route=conversation&session=${session}&title=Ship%20mobile%20relay`;
    const at = Date.now();
    const says = (text: string, seconds: number): api.Item => ({ type: 'assistant', text, model: null, at_unix_ms: at + seconds * 1000 });
    const step = (id: string, output: string): api.Item[] => [
      { type: 'tool_call', call_id: id, name: 'bash', intent: `Check ${id}`, summary: `run ${id}`, args: '{}', args_value: { command: `run ${id}` } },
      { type: 'tool_result', call_id: id, name: 'bash', text: output, is_error: false, truncated: false },
    ];
    const lines = (page: Page) => page.locator('.work-line');
    const settled = async (condition: () => Promise<boolean>, what: string) => {
      const until = Date.now() + TIMEOUT;
      while (!await condition()) {
        if (Date.now() > until) throw new Error(what);
        await Bun.sleep(50);
      }
    };
    const previous = gw.extraItems.get(session);
    const restore = () => {
      if (previous) gw.extraItems.set(session, previous);
      else gw.extraItems.delete(session);
    };
    try {
      await scenario('work: finished steps fold, open again and keep their pictures', conversation, async page => {
        const line = lines(page).first();
        await line.getByText('4 steps').waitFor();
        await line.getByText('+1').waitFor();
        await line.getByText('1 failed').waitFor();
        const tools = page.locator('.turn .tv-head');
        await settled(async () => await tools.count() === 0, 'folded steps are still drawn');
        await page.locator('button.img-thumb img').nth(1).waitFor();
        await page.screenshot({ path: join(OUT, 'work-folded.png'), scale: 'css' });
        await line.tap();
        await settled(async () => await tools.count() === 4, 'the steps did not open');
        if (await line.getAttribute('aria-expanded') !== 'true') throw new Error('the open line does not say so');
        await line.scrollIntoViewIfNeeded();
        await page.screenshot({ path: join(OUT, 'work-open.png'), scale: 'css' });
        await line.tap();
        await settled(async () => await tools.count() === 0, 'the steps did not fold again');
      });
      await scenario('work: a running stretch folds when the answer arrives, but not under the reader', conversation, async page => {
        await lines(page).first().waitFor();
        const count = await lines(page).count();
        gw.append(session, [{ type: 'user', text: 'Check both parts', from_agent: false, at_unix_ms: at }, ...step('one', 'first output'), ...step('two', 'second output')]);
        const running = page.locator('[data-work] .tv-head');
        await running.nth(1).waitFor();
        if (await lines(page).count() !== count) throw new Error('unfinished work has a line');
        gw.append(session, [says('Both parts are fine.', 39.2)]);
        await page.getByText('Worked for 39.2s').waitFor();
        await settled(async () => await running.count() === 0, 'the finished steps did not fold');

        // The reader scrolls up into the next stretch: it finishes, and stays open.
        gw.append(session, [{ type: 'user', text: 'And the others', from_agent: false, at_unix_ms: at + 50_000 }, ...step('three', 'x\n'.repeat(60)), ...step('four', 'y\n'.repeat(60))]);
        await running.nth(1).waitFor();
        await page.locator('.chat-content').evaluate(el => { el.scrollTop = el.scrollHeight - el.clientHeight - 200; el.dispatchEvent(new Event('scroll')); });
        await page.waitForTimeout(200);
        gw.append(session, [says('The others too.\n\n'.repeat(20), 60)]);
        await page.getByText('Worked for 10.0s').waitFor();
        if (await running.count() !== 2) throw new Error('work folded under the reader');
      });
      await scenario('work: the setting shows every step', 'route=settings&section=conversation', async page => {
        await page.getByRole('switch', { name: 'Fold finished work' }).or(page.getByLabel('Fold finished work')).first().tap();
        await page.goto(smoke.url(conversation));
        await page.locator('.turn .tv-head').first().waitFor();
        if (await lines(page).count() !== 0) throw new Error('work is folded although the setting is off');
      });
    } finally {
      restore();
    }
  }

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

  await scenario('terminal: preferred input falls back to observe without permission', 'route=settings&section=terminal', async page => {
    await page.getByLabel('Open terminal in', { exact: true }).selectOption('Input');
    await page.getByLabel('Extra keys', { exact: true }).selectOption('Hidden');
    const original = smoke.gateway.permissions;
    try {
      smoke.gateway.permissions = { control: false, manage: false };
      await page.goto('about:blank');
      await page.goto(smoke.url('route=terminal&live=tmux%3A8%3Aomp-deck%3Aomp-3c4d'));
      await page.locator('.term-status', { hasText: '80×24' }).waitFor();
      await page.getByRole('button', { name: /Observe/ }).waitFor();
      if (await page.locator('.term-input input').isEnabled() || await page.locator('.keys').count()) throw new Error('unexpected terminal controls');
    } finally {
      smoke.gateway.permissions = original;
    }
  });

  await scenario('terminal: input reaches the desktop and echoes', 'route=terminal&live=tmux%3A8%3Aomp-deck%3Aomp-3c4d&title=Refactor%20tmux%20launcher', async (page) => {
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
    'settings: an older desktop without service workers shows the update hint',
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
