// Notifications: Web Push on/off for this phone (permission asked only from a tap), what the
// desktop pushes (turn finished, attention, ended, titles), and the inbox link.

import { type ReactNode, useState } from 'react';
import { api } from '../../../remote/index.ts';
import { usePush } from '../../push-client.ts';
import { useNav } from '../../nav.ts';
import { useClient, useClientState, useFeed, useOnline } from '../../ui/hooks.ts';
import { Card, KeyValues, NeedsS4 } from '../../ui/kit.tsx';
import { DESKTOP_CONFIG_HELP, DESKTOP_SENDER_HELP } from '../../native-push.ts';
import { SectionScreen, ToggleRow, ask } from './common.tsx';
import { useAdminSupport } from './Admin.tsx';
import { when } from './logic.ts';

const DEFAULT_PREFS: api.PushPrefs = { turn_finished: true, attention: true, ended: true, show_titles: false };

export function NotificationsSection(): ReactNode {
  return (
    <SectionScreen title="Notifications">
      <NeedsS4 what="Push notifications">
        <NotificationsBody />
      </NeedsS4>
    </SectionScreen>
  );
}

function NotificationsBody(): ReactNode {
  const nav = useNav();
  const online = useOnline();
  const push = usePush();
  const client = useClient();
  const admin = useAdminSupport();
  const runs = useClientState(s => s.welcome?.features.includes(api.FEATURE_RUNS) === true);
  const answers = useClientState(s => s.welcome?.features.includes(api.FEATURE_PUSH_ANSWERS) === true);
  const ongoing = useClientState(s => s.welcome?.features.includes(api.FEATURE_ONGOING) === true);
  const mayAnswer = useClientState(s => s.welcome?.permissions.control === true);
  const [testing, setTesting] = useState(false);
  const testDelivery = async () => {
    setTesting(true);
    const reply = await ask(client, { op: 'push_test' }, 'Test push');
    setTesting(false);
    if (reply?.type === 'unit') client.notify(push.native
      ? 'Test queued. Press Home now. The desktop sends it in 10 seconds.'
      : 'Test queued on desktop. Look for a notification on this phone.');
  };
  const testNotification = async () => {
    try {
      const registration = await navigator.serviceWorker.getRegistration();
      if (!registration?.active) {
        client.notify('Open the installed app to test local notifications.', 'warn');
        return;
      }
      await registration.showNotification('OmpDeck', { body: 'Local notification test. This did not use the desktop.' });
    } catch {
      client.notify('Could not show a local notification. Check browser and system permissions.', 'warn');
    }
  };
  const device = useFeed({ feed: 'device' }, 'device');
  const state = device?.push ?? null;
  const prefs = state?.prefs ?? DEFAULT_PREFS;
  // On when this browser holds a subscription the desktop also knows.
  const on = push.subscribed && state?.subscribed === true;
  const blocked = push.permission === 'denied';
  // The Android app can switch push off anywhere, but on only where the desktop's FCM sender is set up.
  const senderReady = push.native === null || push.native.desktopSender || on;
  const canToggle = online && !push.busy && push.support === 'supported' && !blocked && senderReady;

  const setPref = (key: keyof api.PushPrefs, value: boolean) => {
    // Freeze both inherited values before changing either parent preference.
    const next = admin ? { ...prefs, agent_messages: prefs.agent_messages ?? prefs.attention,
      agent_titles: prefs.agent_titles ?? prefs.show_titles } : prefs;
    void push.setPrefs({ ...next, [key]: value });
  };

  return (
    <>
      {push.support === 'ios_home_screen' && (
        <div className="banner warn" role="note">
          <span className="grow">
            <b>Add to Home Screen first.</b> On iPhone and iPad, web apps can show notifications only once installed: tap
            Share (the square with an arrow) in Safari, choose <b>Add to Home Screen</b>, then open OmpDeck from the Home
            Screen and come back here.
          </span>
        </div>
      )}
      {push.support === 'unsupported' && (
        <div className="banner warn" role="note">
          <span className="grow">This browser cannot receive Web Push notifications. Try Chrome, Edge, Firefox or Safari 16.4+.</span>
        </div>
      )}
      {push.native !== null && !push.native.desktopSender && (
        <div className="banner warn" role="note">
          <span className="grow">
            <b>Firebase is not set up on this desktop.</b> {DESKTOP_SENDER_HELP}
          </span>
        </div>
      )}
      {push.native !== null && push.native.desktopSender && !push.native.phoneConfigured && state !== null && state.android_config === undefined && push.error !== DESKTOP_CONFIG_HELP && (
        <div className="banner warn" role="note">
          <span className="grow">{DESKTOP_CONFIG_HELP}</span>
        </div>
      )}
      {blocked && (
        <div className="banner danger" role="note">
          <span className="grow">
            {push.native === null
              ? 'Notifications are blocked for this site. Allow them in the browser’s site settings, then turn push on here.'
              : 'Notifications are blocked for OmpDeck. Allow them in Android’s app settings, then turn push on here.'}
          </span>
        </div>
      )}
      {push.error !== null && (
        <div className="banner danger" role="alert">
          <span className="grow">{push.error}</span>
        </div>
      )}

      <Card title="Delivery" aside={<span className={`chip ${on ? 'ok' : ''}`}>{push.native ? 'Android' : 'Web Push'}</span>}>
        <ToggleRow
          title="Push notifications"
          hint={
            on
              ? 'This phone is notified while the app is closed or in the background.'
              : push.native === null
                ? 'Asks for permission when you turn it on. Nothing is pushed while the app is open on screen.'
                : 'Asks for notification permission when you turn it on; this phone gets its Firebase setup from your desktop. Nothing is pushed while the app is open on screen.'
          }
          on={on}
          disabled={!canToggle}
          onChange={(next) => void (next ? push.enable() : push.disable())}
        />
        <KeyValues
          rows={[
            ['Permission', <span className={`chip ${push.permission === 'granted' ? 'ok' : push.permission === 'denied' ? 'danger' : ''}`}>{push.permission}</span>],
            ['On the desktop', <span className={`chip ${state?.subscribed === true ? 'ok' : ''}`}>{state === null ? 'unknown' : state.subscribed ? 'subscribed' : 'not subscribed'}</span>],
            state?.since_unix_ms != null ? ['Since', when(state.since_unix_ms)] : null,
          ]}
        />
        {admin && <>
          <button type="button" className="button block spaced" disabled={!online || !on || blocked || push.busy || testing}
            onClick={() => void testDelivery()}>{testing ? 'Requesting test…' : 'Send test from desktop'}</button>
          <p className="muted small note">{!on ? 'Turn on push to test delivery to this phone.'
            : push.native ? 'Press Home after tapping. Android hides alerts while this desktop is visible. The test sends after 10 seconds.'
            : 'Uses the desktop’s Web Push service, even with this page open.'}</p>
        </>}
        {push.native === null && push.support === 'supported' && push.permission === 'granted' && (
          <button type="button" className="button block spaced" onClick={() => void testNotification()}>Test local notification</button>
        )}
      </Card>

      <Card title="Notify me when">
        <ToggleRow
          title="A turn finishes"
          hint="omp finished answering and is waiting for you."
          on={prefs.turn_finished}
          disabled={!online || !on || push.busy}
          onChange={(value) => setPref('turn_finished', value)}
        />
        <ToggleRow
          title="A session needs attention"
          hint="An approval, a question or a dialog is waiting."
          on={prefs.attention}
          disabled={!online || !on || push.busy}
          onChange={(value) => setPref('attention', value)}
        />
        <ToggleRow
          title="A session ends"
          hint="omp exited or crashed."
          on={prefs.ended}
          disabled={!online || !on || push.busy}
          onChange={(value) => setPref('ended', value)}
        />
        {admin && <ToggleRow title="An agent sends a message" hint="Independent of approvals and questions."
          on={prefs.agent_messages ?? prefs.attention} disabled={!online || !on || push.busy}
          onChange={value => setPref('agent_messages', value)} />}
        {runs && <ToggleRow title="GitHub runs end" hint="The runs of something pushed from the desktop passed or failed."
          on={prefs.github_runs === true} disabled={!online || !on || push.busy}
          onChange={value => setPref('github_runs', value)} />}
        {answers && <ToggleRow title="Quiet while I am at the computer"
          hint="Held back while you use the desktop and it can tell you itself. Sent once you step away, unless you saw it there."
          on={prefs.quiet !== false} disabled={!online || !on || push.busy}
          onChange={value => setPref('quiet', value)} />}
      </Card>

      {ongoing && push.native !== null && <Card title="While sessions work">
        <ToggleRow title="Keep a notification up"
          hint={<>
            One silent notification counts the working{prefs.attention ? ' and waiting' : ''} sessions, with a running clock, and
            goes when they are done.{' '}
            {prefs.show_titles ? 'It names the longest-running session and its current step. ' : ''}
            {answers && prefs.quiet !== false ? 'Not shown while you use the desktop.' : ''}
          </>}
          on={prefs.ongoing === true} disabled={!online || !on || push.busy}
          onChange={value => setPref('ongoing', value)} />
      </Card>}

      <Card title="Lock screen">
        <ToggleRow
          title="Show session titles"
          hint={
            <>
              <span className="privacy">Privacy</span>{' '}
              {push.native === null
                ? 'Titles pass through Apple’s, Google’s or Mozilla’s push service (encrypted) and show on the lock screen.'
                : 'Titles reach this phone encrypted end to end through Google’s Firebase Cloud Messaging (Google sees delivery times, never the titles) and show on the lock screen.'}{' '}
              Off: “A session finished”.
            </>
          }
          on={prefs.show_titles}
          disabled={!online || !on || push.busy}
          onChange={(value) => setPref('show_titles', value)}
        />
        {answers && <ToggleRow title="Show questions and answer them"
          hint={<>
            A question shows its text, such as the command to run{mayAnswer ? ', with its answers as buttons' : ''}.{' '}
            {!mayAnswer ? 'This phone may only view sessions, so it gets no buttons. '
              : push.native ? 'Allowing something asks to unlock the phone first. '
              : 'A browser does not ask to unlock the phone first: whoever holds it can answer. '}
            Off: “A session needs your attention”.
          </>}
          on={prefs.answers ?? prefs.show_titles} disabled={!online || !on || push.busy}
          onChange={value => setPref('answers', value)} />}
        {admin && <ToggleRow title="Show agent message titles"
          hint="Show the session and message titles, never the message body. Off: “An agent sent you a message”."
          on={prefs.agent_titles ?? prefs.show_titles} disabled={!online || !on || push.busy}
          onChange={value => setPref('agent_titles', value)} />}
      </Card>

      <button type="button" className="button block nav-link" onClick={() => nav.setTab('inbox')}>
        <span className="grow">Open the inbox</span>
        <span className="muted small">finished, failed and waiting sessions</span>
        <span aria-hidden="true">›</span>
      </button>
    </>
  );
}
