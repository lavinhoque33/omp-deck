// Shared building blocks: sheets (styled header + body), destructive confirmations, key/value
// rows, the connection pill with the desktop switcher, toasts, the bottom nav and the app banners.

import { type ReactNode, createContext, useContext, useEffect, useId, useSyncExternalStore } from 'react';
import { ACTION_LABEL, downloadFraction, updateOffer } from '../native-update.ts';
import { applyUpdate, cancelUpdate, updates } from '../update.ts';
import { install, installHelp, promptInstall } from '../install.ts';
import type { Tab } from '../nav.ts';
import { hasBookmarks, hasReviewMarks, hasS4, hasSavedReview } from '../client.ts';
import { useClient, useClientState, useDesktops, useDesktopsState, useNativeUpdate, useNow } from './hooks.ts';

// ---- sheets ---------------------------------------------------------------------------------------

export function Sheet({
  title,
  icon,
  destructive = false,
  onClose,
  children,
}: {
  title: string;
  icon?: ReactNode;
  destructive?: boolean;
  onClose: () => void;
  children: ReactNode;
}): ReactNode {
  const titleId = useId();
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);
  return (
    <>
      <div className="backdrop" onClick={onClose} aria-hidden="true" />
      <section className={`sheet${destructive ? ' destructive' : ''}`} role="dialog" aria-modal="true" aria-labelledby={titleId}>
        <div className="handle" />
        <header>
          {icon !== undefined && <span className={destructive ? 'danger-icon' : 'sheet-icon'}>{icon}</span>}
          <h3 id={titleId}>{title}</h3>
          <button type="button" className="icon-btn" onClick={onClose} aria-label="Close">
            ✕
          </button>
        </header>
        <div className="sheet-body">{children}</div>
      </section>
    </>
  );
}

/**
 * A destructive confirmation: names exactly what goes (`facts`), with a red primary button. The
 * gateway does not ask again (R4); this sheet is the confirmation.
 */
export function ConfirmSheet({
  title,
  message,
  facts,
  confirm,
  busy = false,
  disabled = false,
  onConfirm,
  onCancel,
}: {
  title: string;
  message: ReactNode;
  facts: readonly (readonly [string, ReactNode])[];
  confirm: string;
  busy?: boolean;
  disabled?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}): ReactNode {
  return (
    <Sheet title={title} icon="⌫" destructive onClose={onCancel}>
      <p>{message}</p>
      {facts.map(([key, value]) => (
        <div className="reclaim" key={key}>
          <span>{key}</span>
          <strong>{value}</strong>
        </div>
      ))}
      <div className="buttons pair">
        <button type="button" className="button" onClick={onCancel}>
          Cancel
        </button>
        <button type="button" className="button danger" onClick={onConfirm} disabled={busy || disabled}>
          {busy ? 'Working…' : confirm}
        </button>
      </div>
    </Sheet>
  );
}

// ---- cards and rows -------------------------------------------------------------------------------

export function Card({ title, aside, children }: { title: string; aside?: ReactNode; children: ReactNode }): ReactNode {
  return (
    <section className="card">
      <header>
        <span className="title">{title}</span>
        {aside}
      </header>
      <div className="card-body">{children}</div>
    </section>
  );
}

/** Key/value rows: keys as small caps labels, values as text or chips. */
export function KeyValues({ rows }: { rows: readonly (readonly [string, ReactNode] | null)[] }): ReactNode {
  return (
    <dl className="kv">
      {rows.map((row) =>
        row === null ? null : (
          <KeyValueRow key={row[0]} name={row[0]}>
            {row[1]}
          </KeyValueRow>
        ),
      )}
    </dl>
  );
}

function KeyValueRow({ name, children }: { name: string; children: ReactNode }): ReactNode {
  return (
    <>
      <dt>{name}</dt>
      <dd>{children}</dd>
    </>
  );
}

export function Empty({ title, children }: { title: string; children?: ReactNode }): ReactNode {
  return (
    <div className="empty">
      <b>{title}</b>
      {children}
    </div>
  );
}

/** An on/off switch with depth and a press state; `label` names it for screen readers. */
export function Switch({
  on,
  label,
  disabled = false,
  onChange,
}: {
  on: boolean;
  label: string;
  disabled?: boolean;
  onChange: (on: boolean) => void;
}): ReactNode {
  return (
    <button type="button" role="switch" className="switch" aria-checked={on} aria-label={label} disabled={disabled} onClick={() => onChange(!on)}>
      <i aria-hidden="true" />
    </button>
  );
}

/** Whether the connected desktop speaks slice 4 (`Welcome.features` lists `s4`). */
export function useS4(): boolean {
  return useClientState((state) => hasS4(state.welcome));
}

/** The desktop keeps review comments and shows what a branch or commit changed. */
export function useSavedReview(): boolean {
  return useClientState((state) => hasSavedReview(state.welcome));
}

/** The desktop keeps which files are reviewed. */
export function useReviewMarks(): boolean {
  return useClientState((state) => hasReviewMarks(state.welcome));
}

/** The desktop shows and sets bookmarks (omp session pins). */
export function useBookmarks(): boolean {
  return useClientState((state) => hasBookmarks(state.welcome));
}

/** A session bookmark (omp pin), the desktop's amber bookmark glyph; `decorative` inside a labelled control. */
export function BookmarkMark({ outline = false, decorative = false }: { outline?: boolean; decorative?: boolean }): ReactNode {
  return (
    <svg
      className="bookmark-mark"
      width="11"
      height="11"
      viewBox="0 0 24 24"
      fill={outline ? 'none' : 'currentColor'}
      stroke="currentColor"
      strokeWidth="2"
      strokeLinejoin="round"
      {...(decorative ? { 'aria-hidden': true } : { role: 'img', 'aria-label': 'Bookmarked' })}
    >
      <path d="m19 21-7-4-7 4V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v16z" />
    </svg>
  );
}

/**
 * Stands in for a slice-4 surface when the desktop runs an older OmpDeck: says what is missing
 * and how to get it, instead of failing requests. Renders `children` when the desktop is new
 * enough (or nothing is known yet: offline before the first connection).
 */
export function NeedsS4({ what, children }: { what: string; children?: ReactNode }): ReactNode {
  const welcome = useClientState((state) => state.welcome);
  if (welcome === null || hasS4(welcome)) return children;
  return (
    <div className="empty needs-s4" role="status">
      <b>{what} needs a newer OmpDeck on the desktop</b>
      <span>
        The desktop runs OmpDeck {welcome.gateway_version}, which does not offer this yet. Update OmpDeck on the desktop;
        this phone reconnects by itself.
      </span>
    </div>
  );
}

// ---- desktops -------------------------------------------------------------------------------------

/** Opens the desktop switcher (the app shell provides it; absent where there is no shell). */
export const SwitcherContext = createContext<(() => void) | null>(null);

export function useOpenSwitcher(): (() => void) | null {
  return useContext(SwitcherContext);
}

/** The active desktop's name, as a chip that opens the switcher. */
export function DesktopChip(): ReactNode {
  const open = useOpenSwitcher();
  const desktops = useDesktopsState((state) => state.desktops);
  const activeId = useDesktopsState((state) => state.activeId);
  const name = desktops.find((desktop) => desktop.id === activeId)?.gateway ?? 'Desktop';
  return (
    <button type="button" className="pill desktop-chip" disabled={open === null} onClick={() => open?.()} aria-haspopup="dialog" aria-label={`Desktop ${name}. Switch desktop`}>
      <span className="desk-mark" aria-hidden="true">
        ◆
      </span>
      <span className="desk-name">{name}</span>
      <span className="desk-caret" aria-hidden="true" />
    </button>
  );
}

/** Every paired desktop, the active one marked; a tap switches, and one more can be paired. */
export function DesktopSheet({ onClose }: { onClose: () => void }): ReactNode {
  const desktops = useDesktops();
  const list = useDesktopsState((state) => state.desktops);
  const activeId = useDesktopsState((state) => state.activeId);
  return (
    <Sheet title="Desktops" icon="◆" onClose={onClose}>
      <p>This phone stays paired with each desktop below and talks to one at a time. The others still reach it with notifications.</p>
      <div className="option-list">
        {list.map((desktop) => (
          <button
            key={desktop.id}
            type="button"
            className="option desktop-option"
            aria-pressed={desktop.id === activeId}
            onClick={() => {
              onClose();
              void desktops.switchTo(desktop.id);
            }}
          >
            <span className="grow">
              <b>{desktop.gateway}</b>
              <small>This phone: {desktop.name}</small>
            </span>
            {desktop.id === activeId ? <span className="chip ok">active</span> : <span className="desk-go" aria-hidden="true" />}
          </button>
        ))}
      </div>
      <div className="buttons desktop-add">
        <button
          type="button"
          className="button block"
          onClick={() => {
            onClose();
            desktops.beginAdd();
          }}
        >
          Pair another desktop
        </button>
      </div>
    </Sheet>
  );
}

// ---- connection -----------------------------------------------------------------------------------

/**
 * The header row: the active desktop's name (opens the switcher) and its connection status:
 * connected, reconnecting (with countdown), or stopped (with the reason).
 */
export function ConnectionPill(): ReactNode {
  return (
    <div className="conn-row">
      <DesktopChip />
      <StatusPill />
    </div>
  );
}

function StatusPill(): ReactNode {
  const client = useClient();
  const conn = useClientState((state) => state.conn);
  const now = useNow(1000);
  switch (conn.phase) {
    case 'online':
      return (
        <span className="pill connected" role="status">
          <span className="dot" />
          Connected
        </span>
      );
    case 'loading':
    case 'connecting':
      return (
        <span className="pill conn-wait" role="status">
          <span className="dot warn" />
          Connecting…
        </span>
      );
    case 'waiting': {
      const seconds = conn.retryAt === null ? 0 : Math.max(0, Math.ceil((conn.retryAt - now) / 1000));
      return (
        <button type="button" className="pill conn-wait" onClick={() => client.reconnectNow()}>
          <span className="dot warn" />
          Offline · retry in {seconds}s · tap to retry
        </button>
      );
    }
    case 'stopped':
      return (
        <button type="button" className="pill conn-off" onClick={() => client.reconnectNow()}>
          <span className="dot off" />
          {stopText(conn.stop)} · tap to retry
        </button>
      );
    case 'unpaired':
      return (
        <span className="pill conn-off">
          <span className="dot off" />
          Not paired
        </span>
      );
  }
}

function stopText(stop: string | null): string {
  switch (stop) {
    case 'unauthorized':
      return 'Not authorized (revoked on desktop?)';
    case 'upgrade':
      return 'App update needed';
    case 'rate_limited':
      return 'Relay busy';
    case 'replaced':
      return 'Open in another tab';
    default:
      return 'Disconnected';
  }
}

/** Shown under the header while offline: what is on screen is the last known state. */
export function StaleBanner(): ReactNode {
  const client = useClient();
  const conn = useClientState((state) => state.conn);
  if (conn.phase === 'online' || !conn.everOnline) return null;
  return (
    <div className="banner warn recovery-banner" role="status">
      <span className="grow"><b>Offline: showing the last known state.</b> Actions are disabled until the desktop is back.</span>
      {(conn.phase === 'waiting' || conn.phase === 'stopped') &&
        <button type="button" className="button" onClick={() => client.reconnectNow()}>Retry</button>}
    </div>
  );
}

// ---- toasts ---------------------------------------------------------------------------------------

export function Toasts(): ReactNode {
  const client = useClient();
  const notices = useClientState((state) => state.notices);
  useEffect(() => {
    const first = notices[0];
    if (first === undefined) return;
    const timer = setTimeout(() => client.dismissNotice(first.id), first.tone === 'info' ? 3500 : 7000);
    return () => clearTimeout(timer);
  }, [client, notices]);
  if (notices.length === 0) return null;
  return (
    <div className="toasts" aria-live="polite">
      {notices.map((notice) => (
        <div key={notice.id} className={`toast ${notice.tone}`}>
          <span className="grow">{notice.text}</span>
          <button type="button" className="icon-btn" onClick={() => client.dismissNotice(notice.id)} aria-label="Dismiss">
            ✕
          </button>
        </div>
      ))}
    </div>
  );
}

// ---- bottom nav -----------------------------------------------------------------------------------

const TABS: readonly (readonly [Tab, string, string])[] = [
  ['sessions', 'Sessions', 'M2 7l10-5 10 5-10 5zM2 12l10 5 10-5M2 17l10 5 10-5'],
  ['agents', 'Agents', 'M9 3h6v6H9zM3 16h6v5H3zM15 16h6v5h-6zM12 9v4M6 16v-3h12v3'],
  ['inbox', 'Inbox', 'M3 14l3-9h12l3 9v5H3zM3 14h5l2 3h4l2-3h5'],
  ['settings', 'Settings', 'M3 7h6m4 0h8M3 17h10m4 0h4M9 5h4v4H9zM13 15h4v4h-4z'],
];

export function BottomNav({ tab, badge, onSelect, find }: { tab: Tab; badge: string | null; onSelect: (tab: Tab) => void; find: ReactNode }): ReactNode {
  const update = useNativeUpdate();
  const updateOn = updateOffer(update?.view.state ?? null) !== null;
  return (
    <nav className="nav" aria-label="Main">
      {find}
      {TABS.map(([id, label, glyph]) => (
        <button
          key={id}
          type="button"
          className={tab === id ? 'selected' : ''}
          aria-current={tab === id ? 'page' : undefined}
          onClick={() => onSelect(id)}
        >
          <i aria-hidden="true">
            <svg width="21" height="21" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
              <path d={glyph} />
            </svg>
          </i>
          {label}
          {id === 'inbox' && badge !== null && <span className="badge">{badge}</span>}
          {id === 'settings' && updateOn && <span className="badge" role="img" aria-label="Android update available">1</span>}
        </button>
      ))}
    </nav>
  );
}

// ---- banners --------------------------------------------------------------------------------------

/** Home Screen install: the browser's own dialog where it offers one, else where its menu entry is. */
export function InstallHint({ standalone }: { standalone: boolean }): ReactNode {
  const offer = useSyncExternalStore(install.subscribe, install.get);
  if (standalone) return null;
  if (offer.installed) {
    return (
      <div className="banner" role="status">
        <span>✓</span>
        <span className="grow">Installed. Open OmpDeck from your Home screen.</span>
      </div>
    );
  }
  if (offer.canPrompt) {
    return (
      <div className="banner">
        <span>⇪</span>
        <span className="grow">Install OmpDeck to keep your pairing and get notifications.</span>
        <button type="button" className="button primary" disabled={offer.prompting} onClick={() => void promptInstall()}>
          Install
        </button>
      </div>
    );
  }
  const help = installHelp({ userAgent: navigator.userAgent, maxTouchPoints: navigator.maxTouchPoints, secure: window.isSecureContext });
  return (
    <div className="banner">
      <span>⇪</span>
      <span className="grow">
        Add to Home Screen to keep your pairing and get notifications.
        <span className="muted install-help">{help}</span>
      </span>
    </div>
  );
}

/** "Update available → Reload": the reload waits for open requests unless forced. */
export function UpdateBanner(): ReactNode {
  const client = useClient();
  const update = useSyncExternalStore(updates.subscribe, updates.get);
  const open = useClientState((state) => state.requests.filter((request) => request.status === 'sending' || request.status === 'accepted' || request.status === 'running').length);
  if (!update.available) return null;
  const openRequests = () => client.openRequests;
  if (update.pending) {
    return (
      <div className="banner" role="status">
        <span className="busy" />
        <span className="grow">{open > 0 ? `Reloading after ${open} open request${open === 1 ? '' : 's'} finish…` : 'Reloading…'}</span>
        {open > 0 && (
          <>
            <button type="button" className="button" onClick={cancelUpdate}>
              Later
            </button>
            <button type="button" className="button danger" onClick={() => applyUpdate(openRequests, true)}>
              Reload anyway
            </button>
          </>
        )}
      </div>
    );
  }
  return (
    <div className="banner">
      <span>↻</span>
      <span className="grow">Update available.</span>
      <button type="button" className="button primary" onClick={() => applyUpdate(openRequests, false)}>
        Reload
      </button>
    </div>
  );
}

/**
 * The Android app's own update, in the app (never in a browser): the version on offer and the one
 * action the shell allows. Installing is the user's tap; a check or download never opens the installer.
 */
export function NativeUpdateBanner(): ReactNode {
  const update = useNativeUpdate();
  if (update === null) return null;
  const { view, controller } = update;
  const offer = updateOffer(view.state);
  if (offer === null || view.state === null) return null;
  const { phase } = view.state;
  const fraction = downloadFraction(view.state);
  const failure = view.failure ?? view.state.error;
  const failed = phase === 'error' || failure !== null;
  const text = failed
    ? `The OmpDeck ${offer.latest} update did not finish${failure === null ? '.' : `: ${failure}`}`
    : phase === 'downloading'
      ? `Downloading OmpDeck ${offer.latest}${fraction === null ? '…' : ` · ${Math.round(fraction * 100)}%`}`
      : phase === 'ready'
        ? `OmpDeck ${offer.latest} is downloaded and verified.`
        : phase === 'installing'
          ? `Android is installing OmpDeck ${offer.latest}. Confirm in its installer.`
          : `OmpDeck ${offer.latest} is available for this phone.`;
  return (
    <div className={`banner${failed ? ' warn' : ''}`} role={failed ? 'alert' : 'status'}>
      {offer.action === null ? <span className="busy" /> : <span aria-hidden="true">⤓</span>}
      <span className="grow">{text}</span>
      {offer.action !== null && (
        <button type="button" className="button primary" disabled={view.busy} onClick={() => void controller.install()}>
          {ACTION_LABEL[offer.action]}
        </button>
      )}
    </div>
  );
}

/**
 * Pushed screens (chat, terminal, sections) in the Android app: a strip above the screen, in the
 * layout flow, so it never overlays a header, the composer or the terminal. Browsers get the
 * screen unchanged.
 */
export function NativeUpdateHost({ children }: { children: ReactNode }): ReactNode {
  const native = useNativeUpdate();
  if (native === null) return children;
  return (
    <div className={`update-host${updateOffer(native.view.state) === null ? '' : ' has-update'}`}>
      <div className="update-strip">
        <NativeUpdateBanner />
      </div>
      {children}
    </div>
  );
}
