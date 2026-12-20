import type { ReactNode } from 'react';
import { useNav } from '../nav.ts';
import { QuickButton } from './QuickAccess.tsx';
import { SettingIcon } from '../screens/settings/common.tsx';

/** Keep actions outside the title so long session names never displace navigation. */
export function DetailHeader({ section, title, actions, children }: {
  section: string; title: ReactNode; actions?: ReactNode; children?: ReactNode;
}) {
  const nav = useNav();
  return <header className="top detail-header">
    <div className="line">
      <button type="button" className="back" onClick={nav.pop} aria-label="Back"><SettingIcon name="back" size={23} /></button>
      <div className="grow quick-heading"><div className="detail-section">{section}</div>{title}<QuickButton /></div>
      {actions}
    </div>
    {children}
  </header>;
}
