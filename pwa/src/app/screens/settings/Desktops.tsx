import type { ReactNode } from 'react';
import { useNav } from '../../nav.ts';
import { useClient, useClientState, useDesktops, useDesktopsState, useFeed } from '../../ui/hooks.ts';
import { Card, KeyValues } from '../../ui/kit.tsx';
import { SectionScreen, SettingIcon } from './common.tsx';
import { MODE_LABEL } from './logic.ts';
import { GatewayDiagnostics } from './Admin.tsx';

function Fingerprint({ value }: { value: string }): ReactNode {
  const client = useClient();
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(value);
      client.notify('Desktop fingerprint copied.');
    } catch {
      client.notify('Clipboard unavailable. Select the fingerprint to copy it.', 'warn');
    }
  };
  return <div className="line desktop-fingerprint"><span className="mono">{value}</span>
    <button type="button" aria-label="Copy desktop fingerprint" onClick={() => void copy()}><SettingIcon name="copy" size={17} /></button>
  </div>;
}

export function DesktopsSection(): ReactNode {
  const nav = useNav();
  const desktops = useDesktops();
  const paired = useDesktopsState(state => state.desktops);
  const activeId = useDesktopsState(state => state.activeId);
  const phase = useClientState(state => state.conn.phase);
  const welcome = useClientState(state => state.welcome);
  const device = useFeed({ feed: 'device' }, 'device');
  const permissions = device?.permissions ?? welcome?.permissions;
  const active = paired.find(item => item.id === activeId);
  const others = paired.filter(item => item.id !== activeId);
  const access = permissions && [permissions.control && 'Control', permissions.manage && 'Manage'].filter(Boolean).join(' & ');
  return (
    <SectionScreen title="Desktops" aside={`${paired.length} paired`}>
      {active && <>
        <h3 className="settings-label">Active desktop</h3>
        <section className="card active-machine">
          <div className="line machine-heading">
            <span className="machine-icon"><SettingIcon name="desktops" size={23} /></span>
            <div className="grow"><b>{active.gateway}</b><small>This phone: {device?.name ?? active.name}</small></div>
            <span className={phase === 'online' ? 'accent' : 'warn'}>● {phase}</span>
          </div>
          <KeyValues rows={[
            ['Gateway', welcome ? `OmpDeck ${welcome.gateway_version}` : '—'],
            ['Access', permissions ? access || 'View only' : '—'],
            ['Relay', <span className="mono">{active.relay}</span>],
            ['Fingerprint', <Fingerprint value={active.fingerprint} />],
          ]} />
          <button className="hub-row" type="button" onClick={() => nav.push({ kind: 'settings', section: 'connection' })}>
            <span className="grow accent">Connection details</span><SettingIcon name="next" size={16} />
          </button>
        </section>
      </>}
      {others.length > 0 && <h3 className="settings-label">Other desktops</h3>}
      {others.map(item => <button className="card desktop-row machine-heading" type="button" key={item.id} onClick={() => void desktops.switchTo(item.id)}>
        <span className="machine-icon"><SettingIcon name="desktops" size={23} /></span>
        <span className="grow"><b>{item.gateway}</b><small>This phone: {item.name}</small></span>
        <span className="line accent">Switch <SettingIcon name="next" size={15} /></span>
      </button>)}
      <button type="button" className="button primary block" onClick={() => desktops.beginAdd()}><SettingIcon name="plus" /> Pair another desktop</button>
      <div className="desktop-note"><SettingIcon name="notifications" />Only the active desktop stays connected. Other paired desktops can still send push notifications.</div>
    </SectionScreen>
  );
}

export function ConnectionSection(): ReactNode {
  const client = useClient();
  const pairing = useClientState(state => state.pairing);
  const conn = useClientState(state => state.conn);
  const welcome = useClientState(state => state.welcome);
  const device = useFeed({ feed: 'device' }, 'device');
  return (
    <SectionScreen title="Connection details">
      <Card title={pairing?.gateway ?? 'Desktop'} aside={<span className={`chip ${conn.phase === 'online' ? 'ok' : 'warn'}`}>{conn.phase}</span>}>
        <KeyValues rows={[
          ['Gateway', welcome?.gateway_version ?? '—'],
          device ? ['Mode', MODE_LABEL[device.mode]] : null,
          welcome ? ['Protocol', `v${welcome.protocol}`] : null,
          welcome?.features.length ? ['Features', welcome.features.map(feature => <span className="chip" key={feature}>{feature}</span>)] : null,
          conn.lastClose ? ['Last close', `${conn.lastClose.code} ${conn.lastClose.reason}`.trim()] : null,
        ]} />
        <button type="button" className="button block spaced" disabled={conn.phase === 'online' || conn.phase === 'connecting'} onClick={() => client.reconnectNow()}>
          <SettingIcon name="sync" size={17} />Reconnect
        </button>
      </Card>
      <GatewayDiagnostics />
      {pairing && <Card title="Desktop identity">
        <KeyValues rows={[
          ['Relay', <span className="mono">{pairing.url}</span>],
          ['Fingerprint', <Fingerprint value={pairing.gatewayFingerprint} />],
          ['Paired', new Date(pairing.pairedUnixMs).toLocaleString()],
        ]} />
      </Card>}
    </SectionScreen>
  );
}
