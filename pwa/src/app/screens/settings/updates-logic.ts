import type { api } from '../../../remote/index.ts';

/** Never offer another install while a download or the installed version's hand-over is pending. */
export function appUpdateBusy(app: api.AppUpdateView | null): boolean {
  return app?.installed != null || app?.phase.state === 'downloading' || app?.phase.state === 'applied';
}

/** Older gateways need a successful download before apply; package installs stay desktop-only. */
export async function installAppUpdate(
  updatesV2: boolean,
  applyAllowed: boolean,
  run: (step: api.AppUpdateStep) => Promise<boolean>,
): Promise<void> {
  if (updatesV2 && applyAllowed) {
    await run('install');
  } else if (await run('download') && applyAllowed) {
    await run('apply');
  }
}
