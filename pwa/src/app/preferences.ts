import { useSyncExternalStore } from 'react';
import { THEMES, type ThemeId } from './theme.ts';

// First option is the default. The same allowlists drive the controls and validate storage.
export const choices = {
  color: ['Manual', 'System', 'Light', 'Dark'],
  dark: THEMES.filter(t => t.id !== 'vector-light').map(t => t.id),
  scale: ['100%', '85%', '90%', '95%', '105%', '110%', '115%', '120%', '125%', '130%'],
  density: ['Comfortable', 'Compact', 'Spacious'],
  font: ['Theme default', 'Geist', 'System'], mono: ['JetBrains Mono', 'System monospace'],
  motion: ['System', 'On', 'Off'],
  message: ['Theme default', '14', '15', '16', '17', '18', '20', '22'],
  code: ['Theme default', '11', '12', '13', '14', '15', '16', '18'],
  spacing: ['Theme default', '1.35', '1.5', '1.65', '1.8'],
  tools: ['Collapsed', 'Expanded', 'Compact'],
  timestamps: ['Always', 'On demand', 'Hidden'], counters: ['Session summary', 'Always', 'Hidden'],
  follow: ['At bottom', 'Always', 'Manual'], busy: ['Steer', 'Follow-up'],
  terminalSize: ['11', '8', '9', '10', '12', '13', '14', '15', '16', '18', '20'],
  terminalFont: ['JetBrains Mono', 'System monospace'], palette: ['Terminal dark', 'App theme'],
  mode: ['Observe', 'Input'], keys: ['Always', 'When typing', 'Hidden'],
  cursor: ['Block', 'Underline', 'Bar'], scroll: ['Normal', 'Slow', 'Fast'],
  scrollback: ['5000', '500', '1000', '2500', '10000'],
  startup: ['Sessions', 'Agents', 'Inbox', 'Settings'], sessionView: ['Chat', 'Terminal', 'Last used'],
  explorer: ['Last used', 'Projects', 'Recents', 'Bookmarks'], order: ['Newest first', 'Oldest first', 'Title'],
  agents: ['Last used', 'By session', 'All sessions'], agentFilter: ['All', 'Running', 'Failed', 'Completed'],
  inboxOrder: ['Priority', 'Newest first', 'By project'],
  quickAccess: ['Command palette', 'Left drawer'],
} as const;
const switches = {
  wrap: false, markdown: true, thinking: false, tasks: false, foldWork: true, collapse: false, labels: true, tabs: true,
  enter: false, drafts: true, confirmInterrupt: false, keyboard: false, picker: true,
  fit: true, blink: false, resume: false, rememberGroups: false, rememberRecent: true,
};
export type Choice = keyof typeof choices;
export type Toggle = keyof typeof switches;
export type Preferences = typeof switches & { [K in Choice]: typeof choices[K][number] };
const key = 'ompdeck.phonePreferences';

function load(): Preferences {
  let saved: Record<string, unknown> = {};
  try {
    const data: unknown = JSON.parse(localStorage.getItem(key) ?? '{}');
    if (data && typeof data === 'object') saved = data as Record<string, unknown>;
  } catch { /* Storage is optional. */ }
  const result: Record<string, unknown> = { ...switches };
  for (const name of Object.keys(switches)) if (typeof saved[name] === 'boolean') result[name] = saved[name];
  for (const [name, values] of Object.entries(choices)) {
    result[name] = values.find(value => value === saved[name]) ?? values[0];
  }
  return result as Preferences;
}

let current = load();
const listeners = new Set<() => void>();
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}
export function usePreferences() {
  return useSyncExternalStore(subscribe, () => current);
}
export function updatePreferences(patch: Partial<Preferences>) {
  current = { ...current, ...patch };
  try { localStorage.setItem(key, JSON.stringify(current)); } catch { /* Apply for this visit. */ }
  for (const listener of listeners) listener();
}
export function resolvedTheme(manual: ThemeId, light: boolean): ThemeId {
  if (current.color === 'Manual') return manual;
  return current.color === 'Light' || (current.color === 'System' && light) ? 'vector-light' : current.dark;
}
export function applyPreferences(root: HTMLElement, prefs: Preferences) {
  root.dataset['density'] = prefs.density;
  root.dataset['motion'] = prefs.motion;
  root.dataset['tools'] = prefs.tools;
  root.dataset['wrap'] = String(prefs.wrap);
  root.toggleAttribute('data-message-size', prefs.message !== 'Theme default');
  root.toggleAttribute('data-code-size', prefs.code !== 'Theme default');
  root.toggleAttribute('data-leading', prefs.spacing !== 'Theme default');
  const style = root.style;
  style.setProperty('--phone-scale', String(parseInt(prefs.scale, 10) / 100));
  style.setProperty('--font', prefs.font === 'Theme default' ? '' : prefs.font === 'Geist' ? 'Geist' : 'system-ui');
  style.setProperty('--mono', prefs.mono === 'System monospace' ? 'var(--symbols), ui-monospace, monospace' : '');
  style.setProperty('--message-size', prefs.message === 'Theme default' ? '' : `${prefs.message}px`);
  style.setProperty('--code-size', prefs.code === 'Theme default' ? '' : `${prefs.code}px`);
  style.setProperty('--message-leading', prefs.spacing === 'Theme default' ? '' : prefs.spacing);
}

export function rememberView(view: 'Chat' | 'Terminal') {
  try { localStorage.setItem('ompdeck.lastView', view); } catch { /* Storage is optional. */ }
}
export function preferTerminal() {
  if (current.sessionView !== 'Last used') return current.sessionView === 'Terminal';
  try { return localStorage.getItem('ompdeck.lastView') === 'Terminal'; } catch { return false; }
}

// Never persist conversation text, live keys or titles. Session/project ids belong to one desktop.
type IdField = 'last' | 'groups' | 'recent';
export function readIds(desktop: string | null, field: IdField): string[] | null {
  if (!desktop) return null;
  try {
    const ids: unknown = JSON.parse(localStorage.getItem(`ompdeck.${field}.${desktop}`) ?? 'null');
    return Array.isArray(ids) && ids.every(id => typeof id === 'string') ? ids : null;
  } catch { return null; }
}
export function writeIds(desktop: string | null, field: IdField, ids: string[] | null) {
  if (!desktop) return;
  const name = `ompdeck.${field}.${desktop}`;
  try {
    if (ids === null) localStorage.removeItem(name);
    else localStorage.setItem(name, JSON.stringify(ids));
  } catch { /* Storage is optional. */ }
}
