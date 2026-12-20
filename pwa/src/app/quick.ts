import type { api } from '../remote/index.ts';
import type { Screen, SettingsSection } from './nav.ts';
import { readIds, writeIds } from './preferences.ts';

export const settingKeywords: Record<SettingsSection, string> = {
  'task-agents': 'custom built-in agent definitions enable disable primary model fallback override system prompt',
  accounts: 'provider oauth routing order priority prefer reserve reclaim project global sign out',
  appearance: 'theme colors dark light palette system amoled density font scale size reduce motion',
  conversation: 'chat composer typing enter send drafts keyboard interrupt message font code wrapping line spacing markdown thinking tools tasks timestamps model labels tokens cost follow tabs',
  terminal: 'xterm console font size automatic fit input observe cursor blinking keys keyboard scrollback sensitivity colors',
  navigation: 'startup session view resume explorer projects recents bookmarks groups sorting order agents completed inbox priority find drawer quick access search command palette recent destinations',
  capabilities: 'agent tools permissions sessions worktrees checkpoint rollback git fan out orchestration questions reviews messages',
  memory: 'desktop ram profile limits idle agents cache park detached sessions trim pressure performance balanced saver',
  storage: 'attachments quota uploads disk per phone gib limit',
  notifications: 'push permission privacy alerts session titles agent messages test delivery',
  device: 'phone rename name permissions access forget unpair', desktops: 'pair switch laptop computer',
  connection: 'gateway relay fingerprint protocol reconnect diagnostics ping latency clients jobs live control', usage: 'provider limits quota tokens cost activity reset',
  updates: 'android app version download install plugins relay automatic checks', omp: 'configuration model thinking provider keys behavior',
  backup: 'backup destination restore versions schedule interval server drive cancel job', sync: 'projects folders exclusions restore backups schedule interval cancel job',
};

export const settingTitles: Record<SettingsSection, string> = {
  'task-agents': 'Task agents',
  accounts: 'Accounts',
  appearance: 'Appearance', conversation: 'Conversation', terminal: 'Terminal', navigation: 'Navigation',
  capabilities: 'Agent capabilities', memory: 'Memory management', storage: 'Attachment storage',
  desktops: 'Desktops', connection: 'Connection details', notifications: 'Notifications', device: 'This device',
  usage: 'Usage', omp: 'omp settings', updates: 'Updates', backup: 'Settings backup', sync: 'Project sync',
};

export function destination(screen: Screen): string | null {
  switch (screen.kind) {
    case 'conversation': return screen.session ? `session:${screen.session}` : null;
    case 'settings': return `settings:${screen.section}`;
    case 'changes': case 'worktrees': return `${screen.kind}:${screen.project}`;
    case 'tree': return `tree:${screen.session}`;
    case 'checkpoints': return `checkpoints:${screen.session}`;
    case 'orchestration': case 'running': case 'manager': case 'browse': return screen.kind;
    // Live keys are reusable, and agent labels may contain task details.
    case 'terminal': case 'subagent': return null;
  }
}

export function rememberDestination(desktop: string | null, screen: Screen) {
  const key = destination(screen);
  if (!key) return;
  const ids = readIds(desktop, 'recent') ?? [];
  if (ids[0] !== key) writeIds(desktop, 'recent', [key, ...ids.filter(id => id !== key).slice(0, 7)]);
}

export const scopes = ['All', 'Sessions', 'Projects', 'Agents', 'Actions', 'Settings'] as const;
export type Scope = typeof scopes[number];
export type Command = 'actions' | 'model' | 'meter' | 'compact' | 'handoff' | 'rename';
export interface ConversationCommands {
  live: api.LiveSession | null;
  session: string | null;
  hasUploads: boolean;
  open: (command: Command) => void;
}

export interface SearchItem {
  id: string;
  scope: Exclude<Scope, 'All'>;
  title: string;
  detail: string;
  keywords?: string;
  inPlace?: boolean;
  run: () => void;
}

/** Prefer a matching title over a coincidental folder, prompt or setting keyword. */
export function search(items: SearchItem[], scope: Scope, text: string) {
  const query = text.toLowerCase().trim();
  const terms = query.split(/\s+/);
  const ranked: SearchItem[][] = [[], [], [], []];
  for (const item of items) {
    if (scope !== 'All' && item.scope !== scope) continue;
    const title = item.title.toLowerCase();
    if (title === query) ranked[0]!.push(item);
    else if (title.startsWith(query)) ranked[1]!.push(item);
    else if (terms.every(term => title.includes(term))) ranked[2]!.push(item);
    else {
      const full = `${title} ${item.detail} ${item.keywords ?? ''}`.toLowerCase();
      if (terms.every(term => full.includes(term))) ranked[3]!.push(item);
    }
  }
  return ranked.flat();
}
