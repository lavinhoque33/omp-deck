// Updates: omp jobs open in a terminal; OmpDeck installs and restarts in one action (with
// download/apply sequencing for older gateways). Relay updates restart the relay host and
// connected phones and desktops reconnect automatically.

import { type ReactNode, useState } from 'react';
import type { api } from '../../../remote/index.ts';
import { hasUpdatesV2 } from '../../client.ts';
import { useNav } from '../../nav.ts';
import { age, perform, succeeded } from '../../ui/format.ts';
import { AutomaticChecks } from './Workspace.tsx';
import { useClient, useClientState, useFeed, useNow, useOnline } from '../../ui/hooks.ts';
import { Card, KeyValues, NeedsS4, Sheet } from '../../ui/kit.tsx';
import { Bar, ReadOnlyNote, SectionScreen, SettingIcon, ask, useControl, useManage } from './common.tsx';
import { AndroidUpdateCard } from './AndroidUpdate.tsx';
import { bytes } from './logic.ts';
import { installAppUpdate, appUpdateBusy } from './updates-logic.ts';

export function UpdatesSection(): ReactNode {
  return (
    <SectionScreen title="Updates">
      <AndroidUpdateCard />
      <NeedsS4 what="Updates">
        <UpdatesBody />
      </NeedsS4>
    </SectionScreen>
  );
}

const RUNS: readonly { kind: api.UpdateKind; label: string; detail: string }[] = [
  { kind: 'omp', label: 'Update omp', detail: 'Installs the newest omp release' },
  { kind: 'plugins', label: 'Update plugins', detail: 'Updates every installed omp plugin' },
  { kind: 'stable', label: 'Switch to stable', detail: 'Follows tested releases' },
  { kind: 'canary', label: 'Switch to canary', detail: 'Follows the newest builds' },
];

const INSTALL_LABEL: Record<api.InstallKind, string> = {
  user_dir: 'tarball / install.sh',
  app_image: 'AppImage',
  deb: '.deb package',
  rpm: '.rpm package',
  windows_dir: 'Windows folder',
  dev: 'development build',
  unsupported: 'unsupported install',
};

/** Why OmpDeck cannot be applied from the phone, by install kind. */
function applyBlocked(install: api.InstallKind): string {
  switch (install) {
    case 'deb':
    case 'rpm':
      return 'This install updates through a system password prompt (polkit), which appears on the desktop.';
    case 'dev':
      return 'A development build is updated from its source checkout.';
    default:
      return 'This install cannot replace itself from a phone.';
  }
}

function UpdatesBody(): ReactNode {
  const client = useClient();
  const nav = useNav();
  const now = useNow();
  const online = useOnline();
  const control = useControl();
  const manage = useManage();
  const feed = useFeed({ feed: 'updates' }, 'updates');
  const [running, setRunning] = useState<api.UpdateKind | null>(null);
  const [confirm, setConfirm] = useState<(typeof RUNS)[number] | null>(null);
  const [appBusy, setAppBusy] = useState<api.AppUpdateStep | null>(null);
  const [relayBusy, setRelayBusy] = useState(false);
  const [confirmRelay, setConfirmRelay] = useState(false);
  const updatesV2 = useClientState((state) => hasUpdatesV2(state.welcome));
  const relay = feed?.relay;
  const relayUpdating = relayBusy || relay?.state.state === 'requested' || relay?.state.state === 'running';
  const omp = feed?.omp ?? null;
  const app = feed?.app ?? null;
  const ompNewer = omp?.latest != null && omp.current != null && omp.latest !== omp.current;
  const appNewer = app?.latest != null && app.latest !== app.current;
  const checking = omp?.checking === true || app?.phase.state === 'checking';

  const check = () => void ask(client, { op: 'update_check' }, 'Check for updates');
  const run = async (entry: (typeof RUNS)[number]) => {
    setConfirm(null);
    setRunning(entry.kind);
    const view = await perform(client, { op: 'update_run', kind: entry.kind }, entry.label);
    setRunning(null);
    const result = view?.outcome?.state === 'done' ? view.outcome.result : null;
    if (succeeded(view) && result?.type === 'session') nav.push({ kind: 'terminal', liveKey: result.live.key, title: entry.label });
  };
  const updateApp = async () => {
    if (app === null) return;
    setAppBusy('install');
    try {
      await installAppUpdate(updatesV2, app.apply_allowed, async (step) =>
        succeeded(await perform(client, { op: 'app_update', step }, 'Update OmpDeck')));
    } finally {
      setAppBusy(null);
    }
  };
  const updateRelay = async () => {
    setConfirmRelay(false);
    setRelayBusy(true);
    try {
      await perform(client, { op: 'relay_update' }, 'Update relay');
    } finally {
      setRelayBusy(false);
    }
  };

  return (
    <>
      {online && !manage && <ReadOnlyNote need="manage" />}
      <AutomaticChecks />
      <Card
        title="omp"
        aside={
          <button type="button" className="button" disabled={!control || checking} onClick={check}>
            {checking ? <span className="busy" /> : <SettingIcon name="sync" size={16} />} Check
          </button>
        }
      >
        <KeyValues
          rows={[
            ['Installed', <span className="chip">{omp?.current ?? omp?.version ?? '—'}</span>],
            ['Latest', <span className={`chip ${ompNewer ? 'accent' : 'ok'}`}>{omp?.latest ?? '—'}</span>],
            ['Status', ompNewer ? <span className="chip warn">update available</span> : omp?.latest != null ? <span className="chip ok">up to date</span> : '—'],
            ['Checked', omp?.checked_unix_ms != null ? `${age(omp.checked_unix_ms, now)} ago` : 'never'],
          ]}
        />
        {omp?.error != null && <p className="field-error">{omp.error}</p>}
        <div className="run-list">
          {RUNS.map((entry) => (
            <button
              key={entry.kind}
              type="button"
              className={`button run${entry.kind === 'omp' && ompNewer ? ' primary' : ''}`}
              disabled={!manage || running !== null}
              onClick={() => setConfirm(entry)}
            >
              <span className="grow">
                <b>{entry.label}</b>
                <small>{entry.detail}</small>
              </span>
              {running === entry.kind ? <span className="busy" /> : <span aria-hidden="true">›</span>}
            </button>
          ))}
        </div>
        <p className="muted small note">
          Each job runs in a terminal session on the desktop that opens here. Running omp sessions keep the old version until
          they are restarted.
        </p>
      </Card>

      <Card title="OmpDeck" aside={<span className="chip">{app === null ? '—' : INSTALL_LABEL[app.install]}</span>}>
        <KeyValues
          rows={[
            ['Installed', <span className="chip">{app?.current ?? '—'}</span>],
            [
              'Latest',
              app?.installed != null ? (
                <span className="chip ok">{app.installed} installed</span>
              ) : appNewer ? (
                <span className="chip accent">{app?.latest}</span>
              ) : app?.checked_unix_ms != null ? (
                <span className="chip ok">up to date</span>
              ) : (
                '—'
              ),
            ],
            ['Checked', app?.checked_unix_ms != null ? `${age(app.checked_unix_ms, now)} ago` : 'never'],
            app?.asset != null ? ['Asset', <span className="mono">{app.asset}</span>] : null,
            app?.page_url != null
              ? [
                  'Release',
                  <a className="link" href={app.page_url} target="_blank" rel="noreferrer noopener">
                    release notes ↗
                  </a>,
                ]
              : null,
          ]}
        />
        {app?.installed != null ? (
          <div className="banner" role="status">
            <span className="grow">
              OmpDeck {app.installed} is installed. The desktop switches to it once no session is mid-turn; this phone reconnects by itself.
            </span>
          </div>
        ) : app !== null && <AppPhase phase={app.phase} />}
        {app !== null && !app.apply_allowed && (
          <div className="banner warn" role="note">
            <span className="grow">
              <b>Apply at the desktop.</b> {applyBlocked(app.install)}
            </span>
          </div>
        )}
        <div className="buttons">
          <button type="button" className="button" disabled={!control || checking} onClick={check}>
            <SettingIcon name="sync" size={16} /> Check
          </button>
          <button
            type="button"
            className="button primary"
            disabled={!manage || !appNewer || appBusy !== null || appUpdateBusy(app)}
            onClick={() => void updateApp()}
          >
            {appBusy !== null && <span className="busy" />} Update &amp; restart
          </button>
        </div>
        <p className="muted small note">
          Downloads and installs OmpDeck on the desktop. Once no session is mid-turn, the gateway switches versions
          and an open OmpDeck window restarts with its tabs. This phone reconnects by itself.
        </p>
      </Card>

      {relay != null && (
        <Card title="Relay">
          <KeyValues rows={[
            ['Version', <span className="chip">{relay.version ?? '—'}</span>],
            ['Latest', <span className={`chip ${relay.latest !== null ? 'accent' : 'ok'}`}>{relay.latest ?? 'up to date'}</span>],
            ['Checked', relay.checked_unix_ms !== null ? `${age(relay.checked_unix_ms, now)} ago` : 'never'],
          ]} />
          {relayUpdating && (
            <div className="banner" role="status">
              <span className="grow">Updating the relay… phones and desktops reconnect by themselves</span>
            </div>
          )}
          {relay.state.state === 'done' && relay.installed !== null && (
            <div className="banner" role="status"><span className="grow">Relay {relay.installed} installed</span></div>
          )}
          {relay.state.state === 'failed' && (
            <div className="banner danger" role="alert"><span className="grow">{relay.state.message}</span></div>
          )}
          {relay.error !== null && <p className="field-error">{relay.error}</p>}
          <div className="buttons">
            <button type="button" className="button" disabled={!control || checking} onClick={check}><SettingIcon name="sync" size={16} /> Check</button>
            {relay.remote_update && relay.latest !== null && (
              <button type="button" className="button primary" disabled={!manage || !updatesV2 || relayUpdating} onClick={() => setConfirmRelay(true)}>
                Update relay &amp; restart
              </button>
            )}
          </div>
          {!relay.remote_update && (
            <p className="muted small note">Remote update is off on this relay. The relay operator enables it with --update-dir (docs/relay.md).</p>
          )}
        </Card>
      )}

      {confirmRelay && (
        <Sheet title="Update relay & restart" icon={<SettingIcon name="updates" />} onClose={() => setConfirmRelay(false)}>
          <p>The relay restarts to install the update. Every connected phone and desktop disconnects briefly and reconnects by itself in a few seconds.</p>
          <div className="buttons pair spaced">
            <button type="button" className="button" onClick={() => setConfirmRelay(false)}>Cancel</button>
            <button type="button" className="button primary" disabled={!manage || relayUpdating} onClick={() => void updateRelay()}>Update relay &amp; restart</button>
          </div>
        </Sheet>
      )}

      {confirm !== null && (
        <Sheet title={confirm.label} icon={<SettingIcon name="updates" />} onClose={() => setConfirm(null)}>
          <p>{confirm.detail}. The job runs on the desktop in a new terminal session, which opens on this phone.</p>
          <KeyValues rows={[
            ['Installed omp', omp?.current ?? '—'],
            ['Running sessions', 'keep the old version until restarted'],
          ]} />
          <div className="buttons pair spaced">
            <button type="button" className="button" onClick={() => setConfirm(null)}>Cancel</button>
            <button type="button" className="button primary" onClick={() => void run(confirm)}>
              Run
            </button>
          </div>
        </Sheet>
      )}
    </>
  );
}

function AppPhase({ phase }: { phase: api.UpdatePhase }): ReactNode {
  switch (phase.state) {
    case 'idle':
      return null;
    case 'checking':
      return <p className="muted small note">Checking…</p>;
    case 'downloading':
      return (
        <div className="phase">
          <div className="line spread small">
            <span>Downloading</span>
            <span className="muted">
              {bytes(phase.done)}
              {phase.total !== null && ` / ${bytes(phase.total)}`}
            </span>
          </div>
          <Bar fraction={phase.total === null || phase.total === 0 ? 0 : phase.done / phase.total} tone="accent" />
        </div>
      );
    case 'applied':
      return (
        <div className="banner" role="status">
          <span className="grow">
            Installed. The desktop gateway switches to it once no session is mid-turn; this phone reconnects by itself.
          </span>
        </div>
      );
    case 'needs_manual':
      return (
        <div className="banner warn" role="status">
          <span className="grow">Downloaded. Install it at the desktop (OmpDeck shows the steps there).</span>
        </div>
      );
    case 'failed':
      return (
        <div className="banner danger" role="alert">
          <span className="grow">{phase.message}</span>
        </div>
      );
  }
}
