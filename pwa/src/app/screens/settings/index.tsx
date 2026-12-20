// The settings sections pushed over the Settings hub (`Screen { kind: 'settings', section }`).

import type { ReactNode } from 'react';
import type { SettingsSection } from '../../nav.ts';
import '../../../styles/settings.css';
import { AppearanceSection, type AppearanceProps } from './Appearance.tsx';
import { DesktopsSection, ConnectionSection } from './Desktops.tsx';
import { DeviceSection } from './Device.tsx';
import { PhoneSection } from './Phone.tsx';
import { WorkspaceSection } from './Workspace.tsx';
import { TaskAgents } from './TaskAgents.tsx';
import { Accounts } from './Accounts.tsx';
import { StorageSection } from './Admin.tsx';
import { BackupSection } from './Backup.tsx';
import { NotificationsSection } from './Notifications.tsx';
import { OmpSettingsSection } from './OmpSettings.tsx';
import { SyncSection } from './Sync.tsx';
import { UpdatesSection } from './Updates.tsx';
import { UsageSection } from './Usage.tsx';

export function SettingsSectionScreen({ section, ...appearance }: { section: SettingsSection } & AppearanceProps): ReactNode {
  switch (section) {
    case 'appearance':
      return <AppearanceSection {...appearance} />;
    case 'conversation':
    case 'terminal':
    case 'navigation':
      return <PhoneSection section={section} />;
    case 'accounts':
      return <Accounts />;
    case 'task-agents':
      return <TaskAgents />;
    case 'capabilities':
    case 'memory':
      return <WorkspaceSection section={section} />;
    case 'storage':
      return <StorageSection />;
    case 'desktops':
      return <DesktopsSection />;
    case 'connection':
      return <ConnectionSection />;
    case 'notifications':
      return <NotificationsSection />;
    case 'device':
      return <DeviceSection />;
    case 'usage':
      return <UsageSection />;
    case 'omp':
      return <OmpSettingsSection />;
    case 'updates':
      return <UpdatesSection />;
    case 'backup':
      return <BackupSection />;
    case 'sync':
      return <SyncSection />;
  }
}
