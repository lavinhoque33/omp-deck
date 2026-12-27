// Shared pieces of the settings sections: the pushed-screen frame, rows, bars and the request
// helper for the non-journaled (View) ops.

import type { ReactNode } from 'react';
import type { api } from '../../../remote/index.ts';
import { ClientError, type Client, describeApiError } from '../../client.ts';
import { useNav } from '../../nav.ts';
import { useCan } from '../../ui/hooks.ts';
import { QuickButton } from '../../ui/QuickAccess.tsx';
import { DesktopChip, StaleBanner, Switch } from '../../ui/kit.tsx';

const paths = {
  'task-agents': 'M9 3h6v6H9zM3 15h6v6H3zM15 15h6v6h-6zM12 9v3M6 15v-3h12v3',
  search: 'M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0M15 15l6 6',
  desktops: 'M3 4h18v13H3zM12 17v4M8 21h8',
  connection: 'M9 15l6-6m-4-2 3-3a5 5 0 0 1 7 7l-3 3m-5 3-3 3a5 5 0 0 1-7-7l3-3',
  layers: 'M2 7l10-5 10 5-10 5zM2 12l10 5 10-5M2 17l10 5 10-5',
  plus: 'M5 12h14M12 5v14',
  appearance: 'M12 21a9 9 0 1 1 9-9c0 5-6 1-7 4s3 5-2 5ZM7 11h.5M10 7h.5M15 8h.5M8 15h.5',
  notifications: 'M4 17h16l-2-4v-3a6 6 0 0 0-12 0v3zM10 20q2 3 4 0M12 2v2',
  device: 'M7 2h10q2 0 2 2v16q0 2-2 2H7q-2 0-2-2V4q0-2 2-2M11 18h2',
  omp: 'M3 7h6m4 0h8M3 17h10m4 0h4M9 5h4v4H9zM13 15h4v4h-4z',
  usage: 'M4 20v-7m5 7V5m5 15V9m5 11V3',
  accounts: 'M16 21v-2a6 6 0 0 0-12 0v2M14 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0M17 9h5m-2.5-2.5v5',
  updates: 'M12 3v12m-5-5 5 5 5-5M4 15v5h16v-5',
  backup: 'M6 18a5 5 0 0 1-1-10 7 7 0 0 1 13 1 4.5 4.5 0 0 1 0 9H6',
  sync: 'M3 10a9 9 0 0 1 16-4l2 3m0-6v6h-6M21 14a9 9 0 0 1-16 4l-2-3m0 6v-6h6',
  copy: 'M9 9h11v12H9zM5 15H3V3h11v2',
  back: 'M15 5l-7 7 7 7',
  next: 'M9 5l7 7-7 7',
  up: 'M12 19V5m-6 6 6-6 6 6',
  down: 'M12 5v14m-6-6 6 6 6-6',
  terminal: 'M4 5l7 7-7 7m9 0h7',
  conversation: 'M4 4h16v13H9l-5 4zM8 9h8M8 13h5',
  navigation: 'M12 22a10 10 0 1 0 0-20 10 10 0 1 0 0 20ZM16 8l-2.5 5.5L8 16l2.5-5.5Z',
  capabilities: 'M12 2l9 4v6q0 6-9 10-9-4-9-10V6zM8 12l3 3 5-6',
  memory: 'M5 5h14v14H5zM9 9h6v6H9zM9 2v3m6-3v3M9 19v3m6-3v3M2 9h3m-3 6h3m14-6h3m-3 6h3',
  storage: 'M3 4h18v7H3zM3 13h18v7H3zM6 7.5h2M6 16.5h2',
  check: 'M5 12l4 4L19 6',
  branch: 'M6 3v12m3 3a3 3 0 1 1-6 0 3 3 0 0 1 6 0ZM6 15c0-6 12 0 12-6m3-3a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z',
  folder: 'M3 5h7l3 3h8v12H3zM3 11h18',
  edit: 'm4 16 13-13 4 4-13 13-5 1zM14 6l4 4',
  move: 'M3 12h17m-7-7 7 7-7 7',
  stop: 'M5 5h14v14H5z',
  pause: 'M8 5v14M16 5v14',
  close: 'M6 6l12 12M6 18 18 6',
  delete: 'M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15M10 10v7m4-7v7',
  warning: 'M12 3 2 20h20zM12 9v4m0 3v.5',
};

export function SettingIcon({ name, size = 19 }: { name: keyof typeof paths; size?: number }): ReactNode {
  return <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8"
    strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={paths[name]} /></svg>;
}

export function SectionScreen({ title, aside, local, children }: {
  title: string;
  aside?: ReactNode;
  local?: boolean;
  children: ReactNode;
}): ReactNode {
  const nav = useNav();
  const previous = nav.stack.at(-2);
  return (
    <div className="screen pushed settings">
      <header className="top">
        <div className="line spread">
          <button type="button" className="settings-back" onClick={nav.pop} aria-label="Back">
            <SettingIcon name="back" />{previous?.kind === 'settings' && previous.section === 'desktops'
              ? 'Desktops' : previous?.kind === 'conversation' ? 'Conversation' : previous ? 'Back' : nav.tab.charAt(0).toUpperCase() + nav.tab.slice(1)}
          </button>
          {!local && <DesktopChip />}
        </div>
        <div className="line settings-title"><h2 className="grow">{title}</h2>{aside}<QuickButton /></div>
      </header>
      <div className="body">
        {!local && <StaleBanner />}
        {children}
      </div>
    </div>
  );
}

export function errorText(error: unknown): string {
  return error instanceof ClientError && error.api !== null
    ? describeApiError(error.api)
    : error instanceof Error
      ? error.message
      : String(error);
}

/**
 * Sends a non-journaled request and returns its reply, or null after reporting the problem as a
 * notice (offline, not permitted, refused).
 */
export async function ask(client: Client, op: api.Op, what: string): Promise<api.Resp | null> {
  try {
    return await client.request(op);
  } catch (error) {
    client.notify(`${what}: ${errorText(error)}`, 'error');
    return null;
  }
}

/** Whether this phone may send Manage ops now (online and permitted). */
export function useManage(): boolean {
  const can = useCan();
  return can({ op: 'omp_reset', key: '' });
}

/** Whether this phone may send Control ops now. */
export function useControl(): boolean {
  const can = useCan();
  return can({ op: 'backup_run' });
}

/** A labelled switch row: title and hint on the left, the switch on the right. */
export function ToggleRow({
  title,
  hint,
  on,
  disabled = false,
  onChange,
}: {
  title: string;
  hint?: ReactNode;
  on: boolean;
  disabled?: boolean;
  onChange: (on: boolean) => void;
}): ReactNode {
  return (
    <div className="set-row">
      <div className="grow">
        <b>{title}</b>
        {hint !== undefined && <small>{hint}</small>}
      </div>
      <Switch on={on} label={title} disabled={disabled} onChange={onChange} />
    </div>
  );
}

/** A remaining/used bar; `fraction` 0..1 fills it, the tone colours it. */
export function Bar({ fraction, tone }: { fraction: number; tone: 'ok' | 'warn' | 'danger' | 'accent' }): ReactNode {
  return (
    <span className={`bar ${tone}`} role="presentation">
      <i style={{ width: `${Math.round(Math.max(0, Math.min(1, fraction)) * 1000) / 10}%` }} />
    </span>
  );
}

/** Explains why a section is read-only on this phone. */
export function ReadOnlyNote({ need }: { need: 'manage' | 'control' }): ReactNode {
  return (
    <div className="banner warn" role="note">
      <span className="grow">
        This phone has no <b>{need === 'manage' ? 'Manage' : 'Control'}</b> permission, so this is read-only. Grant it on the
        desktop in Settings → Mobile access.
      </span>
    </div>
  );
}
