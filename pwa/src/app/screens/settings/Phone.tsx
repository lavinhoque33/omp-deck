import { choices, type Choice, type Toggle as ToggleName, updatePreferences, usePreferences, writeIds } from '../../preferences.ts';
import { isThemeId, themeInfo } from '../../theme.ts';
import { useDesktopsState } from '../../ui/hooks.ts';
import { Card } from '../../ui/kit.tsx';
import { SectionScreen, ToggleRow } from './common.tsx';

function Select({ name, title, hint }: { name: Choice; title: string; hint?: string }) {
  const prefs = usePreferences();
  const options = choices[name];
  const values = ['scale', 'terminalSize', 'scrollback'].includes(name)
    ? [...options].sort((a, b) => parseInt(a) - parseInt(b)) : options;
  return <label className="set-row phone-choice">
    <span className="grow"><b>{title}</b>{hint && <small>{hint}</small>}</span>
    <select aria-label={title} value={prefs[name]} onChange={event => updatePreferences({ [name]: event.target.value })}>
      {values.map(value => <option key={value} value={value}>{isThemeId(value) ? themeInfo(value).name : value}</option>)}
    </select>
  </label>;
}

function Toggle({ name, title, hint }: { name: ToggleName; title: string; hint?: string }) {
  const prefs = usePreferences();
  const desktops = useDesktopsState(state => state.desktops);
  return <ToggleRow title={title} hint={hint} on={prefs[name]} onChange={on => {
    if (!on && (name === 'resume' || name === 'rememberGroups' || name === 'rememberRecent')) {
      const field = name === 'resume' ? 'last' : name === 'rememberGroups' ? 'groups' : 'recent';
      for (const desktop of desktops) writeIds(desktop.id, field, null);
    }
    updatePreferences({ [name]: on });
  }} />;
}

export function DisplayOptions({ colors = false }: { colors?: boolean }) {
  const { color } = usePreferences();
  if (colors) return <div className="card color-options">
    <Select name="color" title="Color mode" hint={color === 'System' ? 'Uses Vector Light during light mode.' : 'Pick a theme below for manual mode.'} />
    {(color === 'System' || color === 'Dark') && <Select name="dark" title="Dark theme" />}
  </div>;
  return <Card title="Display">
    <Select name="scale" title="Application scale" />
    <Select name="density" title="Density" />
    <Select name="font" title="UI font" />
    <Select name="mono" title="Code font" />
    <Select name="motion" title="Reduce motion" />
  </Card>;
}

function Conversation() {
  return <>
    <div className="card reading-sample">The build passed. Check <code>src/main.tsx</code> before merging.</div>
    <Card title="Reading">
      <Select name="message" title="Message size" />
      <Select name="code" title="Code size" />
      <Select name="spacing" title="Line spacing" />
      <Toggle name="wrap" title="Wrap code blocks" />
      <Toggle name="markdown" title="Render Markdown" hint="Turn off to read the original message text." />
      <Select name="follow" title="Follow new messages" />
    </Card>
    <Card title="Activity">
      <Toggle name="foldWork" title="Fold finished work" hint="Steps before an answer become one line. Tap it to open them." />
      <Toggle name="thinking" title="Expand thinking" />
      <Select name="tools" title="Tool calls" />
      <Toggle name="tasks" title="Expand subagent tasks" />
      <Toggle name="collapse" title="Collapse completed tools" hint="You can reopen individual results." />
      <Select name="timestamps" title="Timestamps" />
      <Toggle name="labels" title="Show model labels" />
      <Select name="counters" title="Tokens and cost" />
      <Toggle name="tabs" title="Show session tabs" />
    </Card>
    <Card title="Composer">
      <Toggle name="enter" title="Enter to send" hint="Shift+Enter inserts a line break." />
      <Select name="busy" title="While working" />
      <Toggle name="drafts" title="Remember drafts" hint="Keep unsent text while switching chats in this app. Never written to disk." />
      <Toggle name="confirmInterrupt" title="Confirm interruption" />
      <Toggle name="keyboard" title="Keep keyboard open after sending" />
      <Toggle name="picker" title="Show model and effort picker" />
    </Card>
  </>;
}

function TerminalOptions() {
  const prefs = usePreferences();
  return <>
    <div className="card terminal-sample" data-palette={prefs.palette} style={{ fontSize: Number(prefs.terminalSize), fontFamily: prefs.terminalFont === 'JetBrains Mono' ? 'JetBrains, monospace' : 'ui-monospace, monospace' }}>
      $ git status -sb<br />## main<br />$ <span data-blink={prefs.blink}>{{ Block: '█', Bar: '│', Underline: '_' }[prefs.cursor]}</span>
    </div>
    <Card title="Display">
      <Select name="terminalSize" title="Font size" hint="Used in Control or when auto-fit is off." />
      <Toggle name="fit" title="Fit desktop columns" hint="Automatically size text in Observe and Input." />
      <Select name="terminalFont" title="Terminal font" />
      <Select name="palette" title="Colors" />
      <Select name="cursor" title="Cursor" />
      <Toggle name="blink" title="Blink cursor" />
    </Card>
    <Card title="Interaction">
      <Select name="mode" title="Open terminal in" hint="Input needs Control permission. Resizing the desktop always requires choosing Control manually." />
      <Select name="keys" title="Extra keys" />
      <Select name="scroll" title="Scroll sensitivity" />
      <Select name="scrollback" title="Scrollback lines" />
    </Card>
  </>;
}

function Navigation() {
  return <>
    <Card title="On launch">
      <Select name="startup" title="Start screen" />
      <Toggle name="resume" title="Reopen last conversation" hint="On a fresh launch, open the last chat on this desktop instead. Links and reloads take priority." />
    </Card>
    <Card title="Quick access">
      <Select name="quickAccess" title="Open Find as" hint="Ctrl+Shift+K opens commands. Ctrl+Shift+E switches sessions. On Mac use ⌘ instead of Ctrl." />
      <Toggle name="rememberRecent" title="Remember recent destinations" hint="Keeps up to eight IDs per desktop on this phone. Turning this off clears them for all desktops." />
    </Card>
    <Card title="Sessions">
      <Select name="sessionView" title="Open live sessions in" hint="Saved sessions without a live terminal open in Chat." />
      <Select name="explorer" title="Default list" />
      <Select name="order" title="Sort loaded sessions" />
      <Toggle name="rememberGroups" title="Remember expanded projects" hint="Saved separately for each desktop." />
    </Card>
    <Card title="Agents">
      <Select name="agents" title="Default view" />
      <Select name="agentFilter" title="Default filter" />
    </Card>
    <Card title="Inbox">
      <Select name="inboxOrder" title="Group notifications" />
    </Card>
  </>;
}

export function PhoneSection({ section }: { section: 'conversation' | 'terminal' | 'navigation' }) {
  const title = { conversation: 'Conversation', terminal: 'Terminal', navigation: 'Navigation' }[section];
  return <SectionScreen title={title} local aside="On this phone">
    {section === 'conversation' ? <Conversation /> : section === 'terminal' ? <TerminalOptions /> : <Navigation />}
  </SectionScreen>;
}
