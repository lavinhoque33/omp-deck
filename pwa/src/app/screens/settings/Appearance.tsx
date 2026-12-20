import type { ReactNode } from 'react';
import { THEMES, type ThemeId, themeInfo } from '../../theme.ts';
import { SectionScreen, SettingIcon } from './common.tsx';
import { DisplayOptions } from './Phone.tsx';
import { usePreferences } from '../../preferences.ts';

export interface AppearanceProps {
  theme: ThemeId;
  onTheme: (theme: ThemeId) => void;
}

export function AppearanceSection({ theme, onTheme }: AppearanceProps): ReactNode {
  const { color } = usePreferences();
  return (
    <SectionScreen title="Appearance" local aside="On this phone">
      <section className="card theme-example" aria-label="Conversation preview">
        <div className="example-prompt">Check the relay after reconnecting.</div>
        <div className="line example-model"><b>OMP</b><span className="grow">Sonnet 4.5 · High</span>9:41</div>
        <div className="line example-tool"><SettingIcon name="terminal" size={17} /><span className="grow">Run relay tests</span><span className="accent">12 passed</span></div>
        The relay reconnects cleanly. No duplicate events in <code>relay.ts</code>.
      </section>
      <DisplayOptions colors />
      <div className="line spread settings-label"><h3>Manual theme</h3><span aria-live="polite">{themeInfo(theme).name} active</span></div>
      <div className="theme-tiles" role="radiogroup" aria-label="Theme">
        {THEMES.map(entry => (
          <label key={entry.id} className="theme-tile">
            <input type="radio" name="theme" checked={color === 'Manual' && entry.id === theme} onChange={() => onTheme(entry.id)} />
            <span className="theme-preview" data-theme={entry.id} aria-hidden="true">
              <span className="tp-top"><i className="tp-dot" /><i className="tp-title" /><i className="tp-pill" /></span>
              <span className="tp-card"><span className="tp-lines"><i /><i className="short" /></span></span>
              <span className="line"><i className="tp-dot" /><i className="tp-title" /></span>
              <span className="tp-nav"><i className="tp-tab" /><i className="tp-btn" /></span>
            </span>
            <span className="tile-name">{color === 'Manual' && entry.id === theme && <SettingIcon name="check" size={15} />}{entry.name}</span>
          </label>
        ))}
      </div>
      <DisplayOptions />
    </SectionScreen>
  );
}
