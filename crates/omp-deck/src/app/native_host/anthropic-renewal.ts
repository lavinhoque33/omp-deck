import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import type { ExtensionAPI, ExtensionContext } from '@oh-my-pi/pi-coding-agent';

const key = 'anthropic:oauth';
const scope = 'oauth-org-policy';
const hour = 3600000;
const cache = join(process.env.XDG_CACHE_HOME || join(homedir(), '.cache'), 'omp-renewal');

async function recover(ctx: ExtensionContext) {
  const auth = ctx.modelRegistry.authStorage;
  const rows = auth.credentials.list('anthropic').filter(r => !r.disabledCause && r.credential.type === 'oauth');
  if (!rows.length) return;
  for (const block of auth.blocks.list(rows.map(r => r.id))) {
    const { credentialId: id, blockedUntilMs: until } = block;
    if (block.providerKey !== key || block.blockScope !== scope || until <= Date.now()) continue;
    // Leave fresh denials alone. OMP 19.9.1 sets a seven-day deadline.
    const since = block.updatedAtMs ?? until - 168 * hour;
    if (Date.now() - since < hour) continue;
    const row = rows.find(r => r.id === id)?.credential;
    if (row?.type !== 'oauth' || !row.accountId || !row.orgId) continue;
    const file = join(cache, Bun.hash(`${row.accountId}:${row.orgId}`).toString(16));
    const next = await readFile(file, 'utf8').catch((err: NodeJS.ErrnoException) => {
      if (err.code !== 'ENOENT') throw err;
      return '0';
    });
    if (Number(next) > Date.now()) continue;
    await mkdir(cache, { recursive: true, mode: 0o700 });
    const defer = (ms: number) => writeFile(file, String(Date.now() + ms), { mode: 0o600 });
    await defer(hour);
    // OMP's normal resolver rejects policy-blocked rows before returning a token.
    // Leave token refresh to OMP's usage polling.
    if (!row.access || row.expires <= Date.now()) continue;
    const response = await fetch('https://api.anthropic.com/api/oauth/profile', {
      headers: { Authorization: `Bearer ${row.access}`, 'anthropic-beta': 'oauth-2025-04-20' },
      redirect: 'error', signal: AbortSignal.timeout(4000),
    });
    if (!response.ok) continue;
    const { account, organization: org } = await response.json();
    if (account?.uuid !== row.accountId || org?.uuid !== row.orgId || org.subscription_status !== 'active') continue;
    if (!(org.organization_type === 'claude_pro' && account.has_claude_pro === true) &&
        !(org.organization_type === 'claude_max' && account.has_claude_max === true)) continue;
    // A paid plan is not proof of inference permission. Permit one normal retry,
    // never a loop if Anthropic rejects this personal login again.
    await defer(168 * hour);
    if (auth.blocks.list([id]).some(b => b.providerKey === key && b.blockScope === scope && b.blockedUntilMs === until)) {
      auth.blocks.delete(id, key, scope);
    }
  }
}

export default function renewal(api: ExtensionAPI) {
  let nextCheck = 0;
  const check = async (_event: unknown, ctx: ExtensionContext) => {
    if (ctx.agent.kind !== 'main' || Date.now() < nextCheck) return;
    nextCheck = Date.now() + 60000;
    try { await recover(ctx); }
    catch { ctx.ui.notify('Anthropic renewal check unavailable; keeping the existing block.', 'warning'); }
  };
  api.on('session_start', check);
  api.on('before_agent_start', check);
}
