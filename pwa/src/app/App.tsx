// The app shell: pairing gate, bottom-nav tabs, pushed screens (with browser-back support), the
// always-on `live` and `inbox` feeds, and toasts. One desktop is live at a time: everything below
// the desktop's `ClientContext` is keyed by its id, so switching desktops remounts it with fresh
// navigation, feeds and inbox state.

import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Checkpoints } from './screens/Checkpoints.tsx';
import {
  type Link,
  type Nav,
  NavContext,
  type Route,
  type Screen,
  type Tab,
  deepLinkEntries,
  historyEntry,
  isBaseEntry,
  routeFromHistory,
  startRoute,
  syncedEntry,
} from './nav.ts';
import { readIds, rememberView, usePreferences } from './preferences.ts';
import { AgentsScreen } from './screens/Agents.tsx';
import { ChangesScreen } from './screens/Changes.tsx';
import { ConversationScreen } from './screens/Conversation.tsx';
import { InboxScreen } from './screens/Inbox.tsx';
import { ManagerScreen } from './screens/Manager.tsx';
import { PairingScreen } from './screens/Pairing.tsx';
import { SessionsScreen } from './screens/Sessions.tsx';
import type { SessionPosition } from './screens/fleet/SessionFocus.tsx';
import { SettingsScreen } from './screens/Settings.tsx';
import { SubagentScreen } from './screens/Subagent.tsx';
import { TerminalScreen } from './screens/Terminal.tsx';
import { BrowseScreen } from './screens/fleet/FolderBrowser.tsx';
import { RunningScreen } from './screens/fleet/Running.tsx';
import { Orchestration } from './screens/fleet/Orchestration.tsx';
import { TreeScreen } from './screens/fleet/Tree.tsx';
import { WorktreesScreen } from './screens/fleet/Worktrees.tsx';
import { SettingsSectionScreen } from './screens/settings/index.tsx';
import type { ThemeId } from './theme.ts';
import { ClientContext, useClientState, useDesktops, useDesktopsState, useFeed } from './ui/hooks.ts';
import { BottomNav, DesktopSheet, NativeUpdateHost, SwitcherContext, Toasts } from './ui/kit.tsx';
import { usePushSync } from './push-client.ts';
import { QuickButton } from './ui/QuickAccess.tsx';
import { rememberDestination } from './quick.ts';

export interface AppProps {
  /** The pairing invite the page was opened with (already removed from the URL). */
  initialInvite: string | null;
  /** Where to open first (a `#route=` link, or a notification's `#d=…&s=…` link naming a desktop too). */
  initialLink: Link | null;
  theme: ThemeId;
  onTheme: (theme: ThemeId) => void;
  standalone: boolean;
  /** Registers the handler for deep links arriving while the app runs (notification taps, hash changes). */
  onDeepLink: (open: (link: Link) => void) => void;
  /** Registers the handler for a `#pair=` link opened while the app runs (the hash is already stripped). */
  onInviteLink: (open: (invite: string) => void) => void;
  /** Registers the handler for the Android app's Back: true when the app stepped back itself, false when only the Activity can close. */
  onBack: (back: (() => boolean) | null) => void;
}

function Splash(): ReactNode {
  return (
    <div className="screen">
      <div className="pair-hero" style={{ marginTop: '30dvh' }}>
        <div className="mark">◆</div>
        <span className="busy" />
      </div>
    </div>
  );
}

export function App(props: AppProps): ReactNode {
  const desktops = useDesktops();
  const state = useDesktopsState((current) => current);
  const [invite, setInvite] = useState(props.initialInvite);
  // A link waiting for its desktop's shell to mount (cold start, or a tap for another desktop).
  const [pending, setPending] = useState<Link | null>(props.initialLink);
  // The mounted shell's own handler for links to a screen of the desktop it shows.
  const shellLink = useRef<((route: Route) => void) | null>(null);
  const onShellLink = useCallback((open: ((route: Route) => void) | null) => {
    shellLink.current = open;
  }, []);
  const started = useRef(false);
  const onStarted = useCallback(() => {
    started.current = true;
    setPending(null);
  }, []);
  const { onInviteLink, onDeepLink, onBack } = props;
  useEffect(() => {
    onInviteLink(setInvite);
  }, [onInviteLink]);

  // The Android app's Back: the pairing screens step back as their own buttons do; otherwise the shell's own back.
  const shellBack = useRef<(() => boolean) | null>(null);
  const onShellBack = useCallback((back: (() => boolean) | null) => {
    shellBack.current = back;
  }, []);
  useEffect(() => {
    onBack(() => {
      const now = desktops.getState();
      if (invite !== null || now.attempt !== null || now.adding || now.desktops.length === 0) {
        if (now.attempt !== null) {
          desktops.dismissPairing();
          return true;
        }
        if (now.desktops.length === 0) return false;
        setInvite(null);
        desktops.cancelAdd();
        return true;
      }
      return shellBack.current?.() ?? false;
    });
    return () => onBack(null);
  }, [onBack, desktops, invite]);

  useEffect(() => {
    onDeepLink((link) => {
      const now = desktops.getState();
      // A link for a desktop that is no longer paired opens nothing: its session ids mean nothing here.
      if (link.desktop !== null && !now.desktops.some((desktop) => desktop.id === link.desktop)) return;
      if (link.desktop !== null && link.desktop !== now.activeId) {
        setInvite(null);
        setPending(link);
        void desktops.switchTo(link.desktop);
        return;
      }
      if (link.route === null) return;
      if (shellLink.current !== null) shellLink.current(link.route);
      else setPending(link);
    });
  }, [onDeepLink, desktops]);

  if (!state.loaded) return <Splash />;
  const pairing = invite !== null || state.attempt !== null || state.adding || state.desktops.length === 0;
  // Pairing runs on its own client (toasts and the progress view read it); otherwise the active one.
  const client = state.attempt?.client ?? state.client;
  if (pairing) {
    const screen = <PairingScreen invite={invite} onInvite={setInvite} standalone={props.standalone} />;
    return client === null ? (
      screen
    ) : (
      <ClientContext.Provider value={client}>
        {screen}
        <Toasts />
      </ClientContext.Provider>
    );
  }
  if (state.client === null || state.activeId === null) return <Splash />;
  const route = pending !== null && (pending.desktop === null || pending.desktop === state.activeId) ? pending.route : null;
  return (
    <ClientContext.Provider value={state.client} key={state.activeId}>
      <DesktopHost {...props} initialRoute={route} launching={!started.current} onShellLink={onShellLink} onShellBack={onShellBack} onStarted={onStarted} />
    </ClientContext.Provider>
  );
}

/** Waits for the desktop's client to read its pairing, then shows the shell. */
function DesktopHost(props: ShellProps): ReactNode {
  const phase = useClientState((state) => state.conn.phase);
  const pairing = useClientState((state) => state.pairing);
  if (phase === 'loading' || phase === 'unpaired' || pairing === null) {
    return (
      <>
        <Splash />
        <Toasts />
      </>
    );
  }
  return <Shell {...props} />;
}

type ShellProps = Pick<AppProps, 'theme' | 'onTheme' | 'standalone'> & {
  initialRoute: Route | null;
  launching: boolean;
  onShellLink: (open: ((route: Route) => void) | null) => void;
  onShellBack: (back: (() => boolean) | null) => void;
  onStarted: () => void;
};

function Shell({ initialRoute, launching, theme, onTheme, standalone, onShellLink, onShellBack, onStarted }: ShellProps): ReactNode {
  // A link wins; a reload (hash already stripped) resumes from the route the history entry holds.
  const desktop = useDesktopsState((state) => state.activeId);
  const prefs = usePreferences();
  const [start] = useState(() => startRoute(initialRoute, history.state, desktop, () => {
    if (!launching) return { tab: 'sessions', stack: [] };
    const session = prefs.resume && readIds(desktop, 'last')?.[0];
    if (session) return { tab: 'sessions', stack: [{ kind: 'conversation', session, liveKey: null, title: 'Session' }] };
    return { tab: prefs.startup.toLowerCase() as Tab, stack: [] };
  }));
  const [tab, setTabState] = useState<Tab>(start.tab);
  const sessionPosition = useRef<SessionPosition | null>(null);
  const agentPosition = useRef<SessionPosition | null>(null);
  const [agentDrafts] = useState(() => new Map<string, { text: string }>());
  const [stack, setStack] = useState<readonly Screen[]>(() => start.stack);
  const current = useRef<{ tab: Tab; stack: readonly Screen[] }>(start);
  const backPending = useRef(false);
  const applyRoute = useCallback((tab: Tab, stack: readonly Screen[]) => {
    current.current = { tab, stack };
    backPending.current = false;
    setTabState(tab);
    setStack(stack);
  }, []);
  const currentTop = useCallback(() => backPending.current ? undefined : current.current.stack.at(-1), []);
  const [switcher, setSwitcher] = useState(false);
  const openSwitcher = useCallback(() => setSwitcher(true), []);
  // Always followed: running indicators, pending confirmations, and the inbox badge.
  useFeed({ feed: 'live' }, 'live');
  usePushSync();
  const inbox = useFeed({ feed: 'inbox' }, 'inbox');

  // Each pushed screen adds a history entry holding the whole route; the browser back button restores it.
  // The starting entry is kept in step with local navigation (`syncEntry`), so it never goes stale.
  const syncEntry = useCallback((at: Tab, next: readonly Screen[]) => {
    history.replaceState(syncedEntry(history.state, at, next, desktop), '');
  }, [desktop]);
  useEffect(() => {
    syncEntry(start.tab, start.stack);
  }, [syncEntry, start]);
  useEffect(() => {
    const onPop = (event: PopStateEvent) => {
      if (document.querySelector('dialog.quick[open]')) return; // The launcher consumes Back without remounting the current screen.
      const route = routeFromHistory(event.state, desktop);
      if (route === null) applyRoute(current.current.tab, []);
      else applyRoute(route.tab, route.stack);
    };
    window.addEventListener('popstate', onPop);
    return () => window.removeEventListener('popstate', onPop);
  }, [applyRoute, desktop]);

  const push = useCallback((screen: Screen) => {
    const next = [...current.current.stack, screen];
    const entry = historyEntry(current.current.tab, next, false, desktop);
    // Choosing a destination consumes the transient palette entry, not another Back step.
    if (history.state?.quick) history.replaceState(entry, '');
    else history.pushState(entry, '');
    applyRoute(current.current.tab, next);
  }, [applyRoute, desktop]);
  const replace = useCallback(
    (screen: Screen) => {
      const { tab: at, stack: from } = current.current;
      const next = from.length === 0 ? [screen] : [...from.slice(0, -1), screen];
      syncEntry(at, next);
      applyRoute(at, next);
    },
    [applyRoute, syncEntry],
  );
  const pop = useCallback(() => {
    if (current.current.stack.length === 0 || backPending.current) return;
    if (!isBaseEntry(history.state, desktop)) {
      backPending.current = true;
      history.back();
      return;
    }
    // The starting entry has nothing behind it in the app: pop locally and keep the entry current.
    const next = current.current.stack.slice(0, -1);
    syncEntry(current.current.tab, next);
    applyRoute(current.current.tab, next);
  }, [applyRoute, desktop, syncEntry]);
  const setTab = useCallback(
    (next: Tab) => {
      syncEntry(next, []);
      applyRoute(next, []);
    },
    [applyRoute, syncEntry],
  );
  const nav = useMemo<Nav>(() => ({ tab, stack, currentTop, setTab, push, replace, pop }), [tab, stack, currentTop, setTab, push, replace, pop]);

  // The Android app's Back: a sheet closes, then the pushed screen pops (as the browser's back does).
  // Nothing left to close or pop: the Activity may finish.
  const switcherOpen = useRef(switcher);
  switcherOpen.current = switcher;
  useEffect(() => {
    onShellBack(() => {
      const preview = document.querySelector<HTMLDialogElement>('dialog.drawing-viewer[open]');
      if (preview) {
        preview.close();
        return true;
      }
      if (switcherOpen.current) {
        setSwitcher(false);
        return true;
      }
      if (document.querySelector('dialog.quick[open]')) {
        history.back();
        return true;
      }
      const sheet = document.querySelectorAll<HTMLButtonElement>('.sheet > header button[aria-label="Close"]');
      const close = sheet[sheet.length - 1];
      if (close) {
        close.click();
        return true;
      }
      if (current.current.stack.length === 0) return false;
      pop();
      return true;
    });
    return () => onShellBack(null);
  }, [onShellBack, pop]);

  useEffect(() => {
    onShellLink((route) => {
      // One history entry per screen, each holding its route, so the back button restores
      // whatever was showing before the link.
      for (const entry of deepLinkEntries(route, desktop)) history.pushState(entry, '');
      applyRoute(route.tab, route.stack);
    });
    return () => onShellLink(null);
  }, [applyRoute, onShellLink, desktop]);
  // The link that brought this shell up is consumed: a later remount must not replay it.
  useEffect(() => onStarted(), [onStarted]);

  const top = stack.at(-1);
  useEffect(() => {
    if (prefs.rememberRecent && top) rememberDestination(desktop, top);
  }, [desktop, top, prefs.rememberRecent]);
  useEffect(() => {
    if (top?.kind === 'conversation' || top?.kind === 'terminal') rememberView(top.kind === 'terminal' ? 'Terminal' : 'Chat');
  }, [top?.kind]);
  return (
    <NavContext.Provider value={nav}>
      <SwitcherContext.Provider value={openSwitcher}>
        {top === undefined ? (
          <>
            {tab === 'sessions' && <SessionsScreen standalone={standalone} position={sessionPosition} />}
            {tab === 'agents' && <AgentsScreen position={agentPosition} drafts={agentDrafts} />}
            {tab === 'inbox' && <InboxScreen />}
            {tab === 'settings' && <SettingsScreen theme={theme} standalone={standalone} />}
            <BottomNav tab={tab} badge={inbox?.inbox.badge ?? null} onSelect={setTab} find={<QuickButton key={tab} main />} />
          </>
        ) : (
          <NativeUpdateHost>
            <PushedScreen key={`${stack.length}:${JSON.stringify(top)}`} screen={top} theme={theme} onTheme={onTheme} />
          </NativeUpdateHost>
        )}
        {switcher && <DesktopSheet onClose={() => setSwitcher(false)} />}
        <Toasts />
      </SwitcherContext.Provider>
    </NavContext.Provider>
  );
}

function PushedScreen({ screen, theme, onTheme }: { screen: Screen } & Pick<AppProps, 'theme' | 'onTheme'>): ReactNode {
  switch (screen.kind) {
    case 'conversation':
      return <ConversationScreen session={screen.session} liveKey={screen.liveKey} title={screen.title} />;
    case 'subagent':
      return <SubagentScreen session={screen.session} agent={screen.agent} />;
    case 'terminal':
      return <TerminalScreen liveKey={screen.liveKey} title={screen.title} />;
    case 'changes':
      return <ChangesScreen project={screen.project} display={screen.display} />;
    case 'orchestration':
      return <Orchestration />;
    case 'manager':
      return <ManagerScreen />;
    case 'checkpoints':
      return <Checkpoints key={screen.session} session={screen.session} title={screen.title} />;
    case 'tree':
      return <TreeScreen session={screen.session} title={screen.title} />;
    case 'browse':
      return <BrowseScreen />;
    case 'worktrees':
      return <WorktreesScreen project={screen.project} display={screen.display} />;
    case 'running':
      return <RunningScreen />;
    case 'settings':
      return <SettingsSectionScreen section={screen.section} theme={theme} onTheme={onTheme} />;
  }
}
