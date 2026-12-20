import { type ReactNode, useState } from 'react';
import { api } from '../../remote/index.ts';
import { type SettingsSection, useNav } from '../nav.ts';
import { settingKeywords, settingTitles } from '../quick.ts';
import { updateOffer } from '../native-update.ts';
import { type ThemeId, themeInfo } from '../theme.ts';
import { age } from '../ui/format.ts';
import { useClientState, useDesktops, useDesktopsState, useFeed, useNativeUpdate, useNow } from '../ui/hooks.ts';
import { DesktopChip, Empty, InstallHint, NativeUpdateBanner, StaleBanner, UpdateBanner, useS4 } from '../ui/kit.tsx';
import { Bar, SettingIcon } from './settings/common.tsx';
import { useWorkspaceSupport } from './settings/Workspace.tsx';
import { useAdminSupport } from './settings/Admin.tsx';
import { backupDestinationLabel, percent, remainingTone } from './settings/logic.ts';
import '../../styles/settings.css';


export function SettingsScreen({ theme, standalone }: { theme: ThemeId; standalone: boolean }): ReactNode {
  const desktops = useDesktops();
  const paired = useDesktopsState(state => state.desktops);
  const activeId = useDesktopsState(state => state.activeId);
  const active = paired.find(item => item.id === activeId);
  const nav = useNav();
  const now = useNow();
  const s4 = useS4();
  const workspaceSupported = useWorkspaceSupport();
  const admin = useAdminSupport();
  const welcome = useClientState(state => state.welcome);
  const phase = useClientState(state => state.conn.phase);
  const device = useFeed({ feed: 'device' }, 'device');
  const updates = useFeed({ feed: 'updates' }, 'updates');
  const backup = useFeed({ feed: 'backup' }, 'backup');
  const sync = useFeed({ feed: 'sync' }, 'sync');
  const usage = useFeed({ feed: 'usage' }, 'usage');
  const native = useNativeUpdate();
  const [search, setSearch] = useState<string | null>(null);
  const terms = search?.toLowerCase().trim().split(/\s+/).filter(Boolean) ?? [];
  const selected = themeInfo(theme);
  const tightest = usage?.usage?.tightest_remaining ?? null;
  const remaining = tightest === null ? '—' : `${percent(tightest)} left`;
  const quotaTone = remainingTone(tightest);
  const quotaClass = tightest === null ? '' : `quota-value ${quotaTone}`;
  const available = [
    updates?.omp.latest != null && updates.omp.current != null && updates.omp.latest !== updates.omp.current && 'omp',
    updates?.app.latest != null && updates.app.latest !== updates.app.current && updates.app.latest !== updates.app.installed && 'OmpDeck',
    updates?.relay?.latest != null && updates.relay.latest !== updates.relay.installed && 'Relay',
    native && updateOffer(native.view.state) && 'Android',
  ].filter(Boolean);
  const checked = updates?.app.latest != null && updates.omp.latest != null;
  const updateStatus = available.length ? `${available.length} available` : checked ? 'Up to date' : 'Check now';
  const lastBackup = backup?.last_backup_unix_ms != null ? age(backup.last_backup_unix_ms, now) : null;
  const backupStatus = !backup ? '—' : !backup.available ? 'Unavailable' : !backup.connected ? 'Not configured'
    : !lastBackup ? 'Connected' : lastBackup === 'now' ? 'Just now' : `${lastBackup} ago`;
  const open = (section: SettingsSection) => nav.push({ kind: 'settings', section });
  const row = (section: SettingsSection, value: string, tone = '', title = settingTitles[section]) => {
    const text = `${title} ${value} ${settingKeywords[section]}`.toLowerCase();
    if (!terms.every(term => text.includes(term))) return null;
    const local = ['appearance', 'conversation', 'terminal', 'navigation', 'connection', 'desktops'].includes(section) || (section === 'updates' && native !== null);
    return <button type="button" className="hub-row" key={section} disabled={!local && !s4} onClick={() => open(section)}>
      <SettingIcon name={section} /><span className="grow">{title}</span>
      <span className={`hub-value ${tone}`}>
        {section === 'appearance' && <span className="palette" aria-hidden="true">
          {selected.swatch.slice(1).map(color => <i key={color} style={{ backgroundColor: color }} />)}
        </span>}{value}
      </span>
      <SettingIcon name="next" size={15} />
    </button>;
  };
  const phone = [
    row('appearance', selected.name),
    row('conversation', 'Reading & input'),
    row('terminal', 'Display & keys'),
    row('navigation', 'Startup & lists'),
    row('notifications', !device ? '—' : device.push.subscribed ? 'Push on' : 'Push off', device?.push.subscribed ? 'accent' : ''),
    row('device', device?.name ?? active?.name ?? '—'),
  ];
  const workspace = [
    row('omp', !welcome ? '—' : (device?.permissions ?? welcome.permissions).manage ? 'Editable' : 'Read-only'),
    s4 && welcome?.features.includes(api.FEATURE_TEAM) && row('task-agents', 'Models & prompts'),
    s4 && welcome?.features.includes(api.FEATURE_RECOVERY) && row('accounts', 'Provider routing'),
    workspaceSupported && row('capabilities', 'Tools & recovery'),
    workspaceSupported && row('memory', 'Desktop'),
    admin && row('storage', 'Per phone'),
    row('backup', backupStatus, backup && !backup.connected ? 'warn' : '', backup ? `${backupDestinationLabel(backup.destination)} backup` : settingTitles.backup),
    row('sync', sync ? `${sync.rows.length} project${sync.rows.length === 1 ? '' : 's'}` : '—'),
  ];
  const results = terms.length ? [...phone, ...workspace, row('usage', remaining, quotaClass), row('updates', updateStatus),
    row('desktops', active?.gateway ?? '—'), row('connection', phase)].filter(Boolean) : null;

  return (
    <div className="screen settings settings-hub">
      <header className="top">
        <div className="line spread settings-tools">
          {search === null ? <span>OmpDeck</span> : <input autoFocus type="search" className="input grow" aria-label="Search settings"
            placeholder="Search settings…" value={search} onChange={event => setSearch(event.target.value)}
            onKeyDown={event => { if (event.key === 'Escape') setSearch(null); }} />}
          <button type="button" aria-label={search === null ? 'Search settings' : 'Close search'} onClick={() => setSearch(search === null ? '' : null)}>
            {search === null ? <SettingIcon name="search" size={21} /> : '×'}
          </button>
        </div>
        <div className="line settings-title"><h2>Settings</h2></div>
      </header>
      <div className="body">
        <UpdateBanner /><NativeUpdateBanner /><StaleBanner />
        {!s4 && welcome && <div className="banner warn" role="note">Update OmpDeck {welcome.gateway_version} on the desktop to enable the disabled settings.</div>}
        {results ? (results.length ? results : <Empty title="No matching settings">Try a section name or a different keyword.</Empty>) : <>
          <section className="card workstation" aria-label="Active desktop">
            <div className="line workstation-main">
              <span className="machine-icon"><SettingIcon name="desktops" size={23} /></span>
              <div className="grow"><DesktopChip /><small>{device?.name ?? active?.name}{welcome && ` · Gateway ${welcome.gateway_version}`}</small></div>
              <button type="button" className="status-link" aria-label="Connection details" onClick={() => open('connection')}>
                <span className={phase === 'online' ? 'accent' : 'warn'}>● {phase === 'online' ? 'Online' : phase}</span><SettingIcon name="next" size={15} />
              </button>
            </div>
            <div className="workstation-actions">
              <button type="button" onClick={() => open('desktops')}><SettingIcon name="layers" size={17} />{paired.length} desktop{paired.length === 1 ? '' : 's'}</button>
              <button type="button" onClick={() => desktops.beginAdd()}><SettingIcon name="plus" size={17} />Pair desktop</button>
            </div>
          </section>
          <div className="settings-tiles">
            <button type="button" className="card" disabled={!s4} onClick={() => open('usage')}>
              <span className="line"><SettingIcon name="usage" size={17} /><span className="grow">Usage</span><SettingIcon name="next" size={15} /></span>
              <strong className={quotaClass}>{remaining}</strong>{tightest !== null && <Bar fraction={tightest} tone={quotaTone} />}
            </button>
            <button type="button" className="card" disabled={!s4 && !native} onClick={() => open('updates')}>
              <span className="line"><SettingIcon name="updates" size={17} /><span className="grow">Updates</span><SettingIcon name="next" size={15} /></span>
              <strong className={available.length ? 'warn' : ''}>{updateStatus}</strong>
              {available.length > 0 && <small>{available.join(' · ')}</small>}
            </button>
          </div>
          <h3 className="settings-label">This phone</h3>{phone}
          <h3 className="settings-label">Workspace</h3>{workspace}
          <InstallHint standalone={standalone} />
        </>}
      </div>
    </div>
  );
}
