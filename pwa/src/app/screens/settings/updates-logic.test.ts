/// <reference types="bun" />
import { describe, expect, test } from 'bun:test';
import type { api } from '../../../remote/index.ts';
import { appUpdateBusy, installAppUpdate } from './updates-logic.ts';

describe('phone app update', () => {
  test('v2 installs in one operation', async () => {
    const steps: api.AppUpdateStep[] = [];
    await installAppUpdate(true, true, async (step) => { steps.push(step); return true; });
    expect(steps).toEqual(['install']);
  });

  test('legacy apply waits for the download to finish successfully', async () => {
    const steps: api.AppUpdateStep[] = [];
    const download = Promise.withResolvers<boolean>();
    const pending = installAppUpdate(false, true, async (step) => {
      steps.push(step);
      if (step === 'download') return download.promise;
      return true;
    });
    expect(steps).toEqual(['download']);
    download.resolve(true);
    await pending;
    expect(steps).toEqual(['download', 'apply']);
  });

  test('failed downloads never apply', async () => {
    const steps: api.AppUpdateStep[] = [];
    await installAppUpdate(false, true, async (step) => { steps.push(step); return false; });
    expect(steps).toEqual(['download']);
  });

  test.each([false, true])('desktop-only installs download without applying (v2=%s)', async (v2) => {
    const steps: api.AppUpdateStep[] = [];
    await installAppUpdate(v2, false, async (step) => { steps.push(step); return true; });
    expect(steps).toEqual(['download']);
  });

  test('installed hand-over and active download block duplicate updates', () => {
    const app: api.AppUpdateView = {
      current: '0.20.0', latest: '0.21.0', install: 'user_dir', apply_allowed: true,
      page_url: null, asset: null, checked_unix_ms: 1, phase: { state: 'idle' },
    };
    expect(appUpdateBusy(app)).toBe(false);
    expect(appUpdateBusy({ ...app, installed: '0.21.0' })).toBe(true);
    expect(appUpdateBusy({ ...app, phase: { state: 'downloading', done: 10, total: 100 } })).toBe(true);
    expect(appUpdateBusy({ ...app, phase: { state: 'applied' } })).toBe(true);
    expect(appUpdateBusy({ ...app, phase: { state: 'failed', message: 'Network error' } })).toBe(false);
  });
});
