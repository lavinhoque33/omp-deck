// A live session's terminal: xterm 6 as a renderer only (DOM renderer), fed by the view's
// snapshot and output. Input comes from our own field and key bar, never from xterm, so terminal
// queries are never answered; OSC 52 (clipboard) is swallowed, APC strings (omp's TSP frames)
// are dropped before xterm. A chat-view session draws only through TSP, so its screen stays
// empty: a note says so (keys still reach omp). Observe/Input/Control modes; in
// Control the phone owns the terminal size (`geometry_owned` falls back to Input).

import { FitAddon } from '@xterm/addon-fit';
import { Unicode11Addon } from '@xterm/addon-unicode11';
import { Terminal } from '@xterm/xterm';
import '@xterm/xterm/css/xterm.css';
import { type ReactNode, useCallback, useEffect, useRef, useState } from 'react';
import type { api } from '../../remote/index.ts';
import { ApcStripper } from '../apc.ts';
import { ClientError, type TermView } from '../client.ts';
import { useNav } from '../nav.ts';
import { DetailHeader } from '../ui/DetailHeader.tsx';
import { SettingIcon } from './settings/common.tsx';
import { usePreferences } from '../preferences.ts';
import { DraftRecoveryBar, useEditorDraft } from '../ui/draft.tsx';
import { shortModel, statusLabel } from '../ui/format.ts';
import { useClient, useClientState } from '../ui/hooks.ts';
import { Sheet } from '../ui/kit.tsx';
import { useLive } from './Conversation.tsx';

const encoder = new TextEncoder();
const KEYS: readonly (readonly [string, string])[] = [
  ['Esc', '\x1b'],
  ['Tab', '\t'],
  ['↑', '\x1b[A'],
  ['↓', '\x1b[B'],
  ['←', '\x1b[D'],
  ['→', '\x1b[C'],
  ['Enter', '\r'],
];
const MIN_FONT = 6;
const MAX_FONT = 13;
/** JetBrains Mono advance width per pixel of font size. */
const CELL_RATIO = 0.6;

function endText(end: api.TermEnd): string {
  switch (end.reason) {
    case 'exited':
      return `The session exited${end.code === null ? '' : ` (code ${end.code})`}.`;
    case 'closed':
      return 'The terminal was closed.';
    case 'stale':
      return 'The session was replaced.';
    case 'overflow':
      return 'The phone fell behind; reattach to catch up.';
    case 'disconnected':
      return 'The connection dropped.';
    case 'shutdown':
      return 'The desktop is shutting down.';
    case 'detached':
      return 'The session was detached.';
    case 'not_allowed':
      return 'This phone may no longer view it.';
    case 'too_large':
      return 'The screen was too large to send.';
  }
}

function refusalText(reason: api.InputRefusal): string {
  switch (reason) {
    case 'not_allowed':
      return 'Typing is not permitted for this phone.';
    case 'input_held':
      return 'The desktop is holding input right now.';
    case 'exited':
      return 'The session has exited.';
    case 'read_only':
      return 'This view is read-only.';
    case 'detached':
      return 'The session is detached.';
    case 'stale':
      return 'The session was replaced.';
    case 'rejected':
      return 'The input was refused.';
  }
}

export function TerminalScreen({ liveKey, title }: { liveKey: string; title: string }): ReactNode {
  const client = useClient();
  const nav = useNav();
  const { live } = useLive(liveKey, null);
  const online = useClientState((state) => state.conn.phase === 'online');
  const control = useClientState((state) => state.welcome?.permissions.control ?? false);
  const host = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const viewRef = useRef<TermView | null>(null);
  const prefs = usePreferences();
  const [chosenMode, setMode] = useState<api.ViewMode | null>(null);
  const mode = control ? chosenMode ?? (prefs.mode === 'Input' ? 'input' : 'observe') : 'observe';
  const [focused, setFocused] = useState(false);
  const showKeys = prefs.keys === 'Always' || (prefs.keys === 'When typing' && focused);
  const [attachEpoch, setAttachEpoch] = useState(0);
  const [ended, setEnded] = useState<string | null>(null);
  const [held, setHeld] = useState(false);
  /** The mode of the view attached now; null while (re)attaching (typing would be lost). */
  const [attached, setAttached] = useState<api.ViewMode | null>(null);
  /** The attached view's session runs in the chat view (nothing is drawn on its terminal). */
  const [chat, setChat] = useState(false);
  const [size, setSize] = useState<{ cols: number; rows: number } | null>(null);
  const [ctrl, setCtrl] = useState(false);
  const [line, setLine] = useState('');
  const [modeSheet, setModeSheet] = useState(false);
  const recovery = useEditorDraft(live);
  /** Esc or Ctrl+C went to omp from here: it may have put the prompt back into its desktop composer. */
  const [interrupted, setInterrupted] = useState(false);
  const liveIdentity = live === null ? null : `${live.live.generation}:${live.live.key}`;
  useEffect(() => setInterrupted(false), [liveIdentity]);
  const copyNote = recovery.note;
  useEffect(() => {
    if (copyNote !== null) setInterrupted(false);
  }, [copyNote]);

  /** The phone's message composer for this session (a copied draft is waiting there). */
  const openComposer = () => {
    if (live === null) return;
    const below = nav.stack.at(-2);
    if (below?.kind === 'conversation' && (below.liveKey === live.live.key || (below.session !== null && below.session === live.session))) {
      nav.pop();
      return;
    }
    nav.replace({ kind: 'conversation', session: live.session, liveKey: live.live.key, title: live.title ?? live.label });
  };

  // The terminal renderer, created once.
  useEffect(() => {
    const element = host.current;
    if (element === null) return;
    const colors = getComputedStyle(element);
    const cursor = prefs.cursor.toLowerCase() as 'bar' | 'block' | 'underline';
    const term = new Terminal({
      allowProposedApi: true,
      disableStdin: true,
      cursorBlink: prefs.blink,
      cursorStyle: cursor,
      cursorInactiveStyle: cursor,
      fontFamily: prefs.terminalFont === 'JetBrains Mono' ? 'JetBrains, ui-monospace, monospace' : 'ui-monospace, monospace',
      fontSize: Number(prefs.terminalSize),
      scrollback: Number(prefs.scrollback),
      theme: { background: '#00000000', foreground: colors.color, cursor: colors.color, cursorAccent: colors.backgroundColor },
      allowTransparency: true,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.loadAddon(new Unicode11Addon());
    term.unicode.activeVersion = '11';
    // OSC 52 would write the phone's clipboard from terminal output: never.
    const osc = term.parser.registerOscHandler(52, () => true);
    term.open(element);
    termRef.current = term;
    fitRef.current = fit;
    return () => {
      osc.dispose();
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
    };
  }, []);

  /** Fits the font so the gateway's columns fill the width (Observe/Input follow the desktop size). */
  const fitFont = useCallback((cols: number) => {
    const term = termRef.current;
    const element = host.current;
    if (term === null || element === null || cols <= 0) return;
    const width = element.clientWidth - 20;
    const font = prefs.fit ? Math.max(MIN_FONT, Math.min(MAX_FONT, Math.floor((width / cols / CELL_RATIO) * 10) / 10))
      : Number(prefs.terminalSize);
    if (term.options.fontSize !== font) term.options.fontSize = font;
  }, [prefs.fit, prefs.terminalSize]);

  // Attach (again on mode change, reconnect, or a manual reattach).
  useEffect(() => {
    const term = termRef.current;
    if (term === null || live === null || !online) return;
    let cancelled = false;
    let snapshotting = false;
    // omp's TSP frames and other APC strings: xterm draws none of them (see apc.ts).
    let apc = new ApcStripper();
    setEnded(null);
    const sink = {
      snapshot(bytes: Uint8Array, last: boolean) {
        if (!snapshotting) {
          term.reset();
          apc = new ApcStripper();
          snapshotting = true;
        }
        term.write(apc.filter(bytes));
        if (last) snapshotting = false;
      },
      output(bytes: Uint8Array) {
        term.write(apc.filter(bytes));
      },
      resize(cols: number, rows: number) {
        setSize({ cols, rows });
        if (term.cols !== cols || term.rows !== rows) term.resize(cols, rows);
        if (mode !== 'control') fitFont(cols);
      },
      end(end: api.TermEnd) {
        if (!cancelled) setEnded(endText(end));
      },
      state(inputHeld: boolean) {
        setHeld(inputHeld);
      },
      refused(reason: api.InputRefusal) {
        client.notify(refusalText(reason), 'warn');
      },
    };
    client.attach(live.live, mode, sink).then(
      (view) => {
        if (cancelled) {
          view.detach();
          return;
        }
        viewRef.current = view;
        setAttached(view.mode);
        setChat(view.chat);
        if (view.mode === 'control') {
          const fit = fitRef.current;
          term.options.fontSize = Number(prefs.terminalSize);
          const proposed = fit?.proposeDimensions();
          if (proposed !== undefined && proposed.cols > 0 && proposed.rows > 0) {
            term.resize(proposed.cols, proposed.rows);
            view.resize(proposed.cols, proposed.rows);
          }
        }
      },
      (error: unknown) => {
        if (cancelled) return;
        if (error instanceof ClientError && error.api?.code === 'geometry_owned') {
          client.notify('Another view controls this terminal’s size; switched to Input.', 'warn');
          setMode('input');
          return;
        }
        setEnded(error instanceof Error ? error.message : String(error));
      },
    );
    return () => {
      cancelled = true;
      viewRef.current?.detach();
      viewRef.current = null;
      setAttached(null);
    };
  }, [client, live?.live.key, live?.live.generation, mode, online, attachEpoch, fitFont]);

  // Control mode follows the phone's own size (rotation, keyboard).
  useEffect(() => {
    const element = host.current;
    if (element === null) return;
    const observer = new ResizeObserver(() => {
      const term = termRef.current;
      const view = viewRef.current;
      if (term === null) return;
      if (view?.mode === 'control') {
        const proposed = fitRef.current?.proposeDimensions();
        if (proposed !== undefined && proposed.cols > 0 && proposed.rows > 0 && (proposed.cols !== term.cols || proposed.rows !== term.rows)) {
          term.resize(proposed.cols, proposed.rows);
          view.resize(proposed.cols, proposed.rows);
        }
      } else {
        fitFont(term.cols);
      }
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [fitFont]);

  // Touch scrolling through the scrollback.
  useEffect(() => {
    const element = host.current;
    if (element === null) return;
    let lastY: number | null = null;
    let carry = 0;
    const start = (event: TouchEvent) => {
      lastY = event.touches[0]?.clientY ?? null;
      carry = 0;
    };
    const move = (event: TouchEvent) => {
      const term = termRef.current;
      const y = event.touches[0]?.clientY;
      if (term === null || y === undefined || lastY === null) return;
      const lineHeight = (term.options.fontSize ?? 12) * 1.2;
      carry += (lastY - y) * (prefs.scroll === 'Fast' ? 2 : prefs.scroll === 'Slow' ? 0.5 : 1);
      lastY = y;
      const lines = Math.trunc(carry / lineHeight);
      if (lines !== 0) {
        term.scrollLines(lines);
        carry -= lines * lineHeight;
      }
      event.preventDefault();
    };
    element.addEventListener('touchstart', start, { passive: true });
    element.addEventListener('touchmove', move, { passive: false });
    return () => {
      element.removeEventListener('touchstart', start);
      element.removeEventListener('touchmove', move);
    };
  }, [prefs.scroll]);

  const typing = mode !== 'observe' && attached !== null && attached !== 'observe' && ended === null && online && !held;
  const send = (bytes: Uint8Array<ArrayBuffer>, ctrlC = false) => {
    const view = viewRef.current;
    if (view === null || !view.input(bytes, ctrlC)) {
      client.notify('Not connected to the terminal.', 'warn');
      return;
    }
    if (ctrlC || (bytes.length === 1 && bytes[0] === 0x1b)) setInterrupted(true);
  };
  const sendText = (text: string) => send(encoder.encode(text));
  const onLine = (value: string) => {
    if (ctrl && value.length > line.length) {
      const char = value.slice(-1).toUpperCase();
      const code = char.charCodeAt(0);
      if (code >= 64 && code <= 95) send(Uint8Array.of(code & 0x1f), code === 67);
      setCtrl(false);
      return;
    }
    setLine(value);
  };

  return (
    <div className="screen pushed terminal">
      <DetailHeader section="Live terminal" title={<h2>{live?.title ?? title}</h2>} actions={<>
        {live?.kind === 'session' && <button type="button" className="pill" onClick={openComposer}>Chat</button>}
        <button type="button" className="pill mode" onClick={() => setModeSheet(true)}>
          {mode === 'observe' ? 'Observe' : mode === 'input' ? 'Input' : 'Control'}
        </button>
      </>} />
      <div className={`term${!prefs.fit && mode !== 'control' ? ' manual-size' : ''}${prefs.palette === 'App theme' ? ' app-palette' : ''}`} ref={host}>
        {ended !== null && (
          <div className="banner danger term-ended">
            <span className="grow">{ended}</span>
            <button type="button" className="button" disabled={live === null || !online} onClick={() => setAttachEpoch((n) => n + 1)}>
              Reattach
            </button>
          </div>
        )}
        {chat && ended === null && live !== null && (
          <div className="banner term-note">
            <span className="grow">
              This session is in chat view: omp draws it natively, so nothing shows here. Keys you send still reach omp. The
              conversation shows the transcript and omp’s dialogs.
            </span>
          </div>
        )}
        {live === null && (
          <div className="banner warn term-ended">
            <span className="grow">This session is not running.</span>
          </div>
        )}
      </div>
      <div className="term-status">
        <span>{live === null ? '' : `${shortModel(live.model)} · ${statusLabel(live)}`}</span>
        <span>
          {held ? 'input held by desktop · ' : ''}
          {size === null ? '' : `${size.cols}×${size.rows}`}
        </span>
      </div>
      <DraftRecoveryBar recovery={recovery} interrupted={interrupted} onDismissOffer={() => setInterrupted(false)}>
        {(note) =>
          note.landed && (
            <button type="button" className="button small-btn" onClick={openComposer}>
              Open message
            </button>
          )
        }
      </DraftRecoveryBar>
      {!showKeys && recovery.offered && <button type="button" className="button" onClick={recovery.copy}
        disabled={!recovery.ready} title={recovery.blocked ?? undefined}>Copy desktop draft</button>}
      {showKeys && <div className="keys" role="toolbar" aria-label="Terminal keys"
        onMouseDown={event => event.preventDefault()}>
        {KEYS.slice(0, 2).map(([label, bytes]) => (
          <button key={label} type="button" disabled={!typing} onClick={() => sendText(bytes)}>
            {label}
          </button>
        ))}
        <button type="button" disabled={!typing} aria-pressed={ctrl} onClick={() => setCtrl(!ctrl)}>
          Ctrl
        </button>
        {KEYS.slice(2).map(([label, bytes]) => (
          <button key={label} type="button" disabled={!typing} onClick={() => sendText(bytes)}>
            {label}
          </button>
        ))}
        <button type="button" disabled={!typing} onClick={() => send(Uint8Array.of(3), true)}>
          Ctrl+C
        </button>
        {recovery.offered && (
          <button
            type="button"
            disabled={!recovery.ready}
            title={recovery.blocked ?? 'Copy the text omp holds unsent on the desktop into this session’s message'}
            onClick={recovery.copy}
            aria-label="Copy desktop draft"
          >
            {recovery.copying ? '…' : <SettingIcon name="copy" />}
          </button>
        )}
      </div>}
      <form
        className="term-input"
        onSubmit={(event) => {
          event.preventDefault();
          if (!typing) return;
          sendText(`${line}\r`);
          setLine('');
        }}
      >
        <input
          className="input"
          value={line}
          onFocus={() => setFocused(true)}
          onBlur={() => { setFocused(false); setCtrl(false); }}
          disabled={!typing}
          onChange={(event) => onLine(event.target.value)}
          placeholder={
            mode === 'observe'
              ? 'Observing: switch to Input to type'
              : attached === null
                ? 'Connecting to the terminal…'
                : ctrl
                  ? 'Ctrl + key…'
                  : 'Type, then Enter'
          }
          autoCapitalize="off"
          autoCorrect="off"
          spellCheck={false}
          aria-label="Line to send to the terminal"
        />
        <button type="submit" className="button primary" disabled={!typing} aria-label="Enter">
          ⏎
        </button>
      </form>
      {modeSheet && (
        <Sheet title="Terminal mode" icon={<SettingIcon name="terminal" />} onClose={() => setModeSheet(false)}>
          <div className="option-list">
            {(
              [
                ['observe', 'Observe', 'Watch only; nothing you do reaches the session.'],
                ['input', 'Input', 'Type into the session; the desktop keeps its size.'],
                ['control', 'Control', 'Type and size the terminal to this phone.'],
              ] as const
            ).map(([id, label, hint]) => (
              <button
                key={id}
                type="button"
                className="option"
                aria-pressed={mode === id}
                disabled={id !== 'observe' && !control}
                onClick={() => {
                  setModeSheet(false);
                  setMode(id);
                }}
              >
                <span className="grow">
                  {label}
                  <small>{id !== 'observe' && !control ? 'Needs the control permission.' : hint}</small>
                </span>
                {mode === id && <span className="chip accent">✓</span>}
              </button>
            ))}
          </div>
        </Sheet>
      )}
    </div>
  );
}
