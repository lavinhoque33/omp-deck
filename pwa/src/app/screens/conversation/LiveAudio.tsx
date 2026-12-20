import { type ReactNode, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import type { api } from '../../../remote/index.ts';
import type { Client } from '../../client.ts';
import { nativeHost } from '../../native.ts';
import { useClient, useClientState } from '../../ui/hooks.ts';
import { Sheet } from '../../ui/kit.tsx';

type Action = Extract<api.Op, { op: 'live_audio' }>['action'];

function meter(context: AudioContext, stream: MediaStream, speaker: boolean): () => number {
  const analyser = context.createAnalyser();
  analyser.fftSize = 512;
  const samples = new Float32Array(analyser.fftSize);
  context.createMediaStreamSource(stream).connect(analyser);
  if (speaker) analyser.connect(context.destination);
  return () => {
    analyser.getFloatTimeDomainData(samples);
    let sum = 0;
    for (const n of samples) sum += n * n;
    return Math.min(1000, Math.round(1000 * Math.sqrt(sum / samples.length)));
  };
}

// One explicit opt-in, one peer. Never reconnect or start a second call on an old grant.
class Voice {
  private closed = false;
  private call = '';
  private context: AudioContext | null = null;
  private peer: RTCPeerConnection | null = null;
  private mic: MediaStream | null = null;
  private input = () => 0;
  private output = () => 0;
  private timer = 0;
  private watchdog = 0;
  private opened = false;
  constructor(private client: Client, private live: api.LiveRef, private status: (message: string, ended: boolean) => void) {}

  private request(action: Action, data = '') {
    return this.client.request({ op: 'live_audio', live: this.live, action, call: this.call, data, input: this.input(), output: this.output() });
  }

  stop(message = '', notify = true) {
    if (this.closed) return;
    this.closed = true;
    window.clearTimeout(this.timer);
    window.clearTimeout(this.watchdog);
    this.mic?.getTracks().forEach(track => track.stop());
    this.peer?.close();
    void this.context?.close();
    if (this.opened && notify) void this.request('stop').catch(() => undefined);
    this.status(message, true);
  }

  async start() {
    try {
      this.context = new AudioContext();
      await this.context.resume();
      if (this.closed) return;
      await this.request('open');
      if (this.closed) { void this.request('stop').catch(() => undefined); return; }
      this.opened = true;
      this.status('Ready for /live', false);
      this.watchdog = window.setTimeout(() => this.stop('No call started.'), 90000);
      await this.poll();
    } catch { this.stop('Live audio needs a connected chat session running a compatible omp.'); }
  }

  private async poll() {
    try {
      const reply = await this.request('poll');
      if (this.closed) return;
      if (reply.type === 'live_audio') {
        const { action, call, data } = reply;
        if (action === 'offer') {
          if (this.peer || this.call || !call) throw new Error();
          this.call = call;
          window.clearTimeout(this.watchdog);
          this.watchdog = window.setTimeout(() => this.stop('Voice connection timed out.'), 14000);
          this.status('Connecting microphone…', false);
          const mic = await navigator.mediaDevices.getUserMedia({ audio: true, video: false });
          if (this.closed) { mic.getTracks().forEach(track => track.stop()); return; }
          this.mic = mic;
          const context = this.context!;
          this.input = meter(context, mic, false);
          const peer = new RTCPeerConnection();
          this.peer = peer;
          for (const track of mic.getAudioTracks()) {
            track.onended = () => this.stop('Microphone disconnected.');
            peer.addTrack(track, mic);
          }
          peer.ontrack = ev => {
            if (!this.closed && ev.track.kind === 'audio') this.output = meter(context, new MediaStream([ev.track]), true);
          };
          peer.onconnectionstatechange = () => {
            if (['failed', 'closed', 'disconnected'].includes(peer.connectionState)) this.stop('Voice disconnected.');
          };
          await peer.setLocalDescription(await peer.createOffer());
          if (this.closed) return;
          await this.request('offer', peer.localDescription!.sdp);
        } else {
          if (!this.peer || call !== this.call) throw new Error();
          if (action === 'answer') {
            await this.peer.setRemoteDescription({ type: 'answer', sdp: data });
            if (this.closed) return;
            this.status('Mic on', false);
          } else if (action === 'mute') {
            this.mic?.getAudioTracks().forEach(track => { track.enabled = data !== 'true'; });
            this.status(data === 'true' ? 'Muted' : 'Mic on', false);
          } else {
            const ack = this.request('close');
            this.stop('', false);
            await ack;
            return;
          }
          await this.request(action);
        }
      }
      if (this.closed) return;
      if (this.call) {
        window.clearTimeout(this.watchdog);
        this.watchdog = window.setTimeout(() => this.stop('Voice connection lost.'), 7000);
      }
      this.timer = window.setTimeout(() => { void this.poll(); }, this.call ? 250 : 600);
    } catch { this.stop('Unable to continue voice. Check the connection and microphone permission.'); }
  }
}

export function LiveAudio({ live }: { live: api.LiveRef }): ReactNode {
  const client = useClient();
  const available = useClientState(s => s.conn.phase === 'online' && !!s.welcome?.permissions.control && s.welcome.features.includes('live_audio'));
  const voice = useRef<Voice | null>(null);
  const [sheet, show] = useState(false);
  const [label, setLabel] = useState('');
  useEffect(() => {
    const stop = () => voice.current?.stop();
    const visibility = () => { if (document.hidden) stop(); };
    const off = nativeHost()?.on('visibility', e => { if (!e.visible) stop(); });
    window.addEventListener('pagehide', stop);
    document.addEventListener('visibilitychange', visibility);
    return () => { off?.(); stop(); window.removeEventListener('pagehide', stop); document.removeEventListener('visibilitychange', visibility); };
  }, [available, client, live.key, live.generation]);
  if (!available || !navigator.mediaDevices || typeof RTCPeerConnection === 'undefined' || typeof AudioContext === 'undefined') return null;
  const start = () => {
    if (voice.current || document.hidden) return;
    show(false);
    setLabel('Connecting…');
    const session = new Voice(client, live, (message, ended) => {
      if (voice.current !== session) return;
      if (ended) voice.current = null;
      setLabel(message);
      if (ended && message) show(true);
    });
    voice.current = session;
    void session.start();
  };
  return <>
    <button type="button" className="attach-btn" aria-label={voice.current ? 'Disconnect phone audio' : 'Phone audio for /live'}
      onClick={() => voice.current ? voice.current.stop() : show(true)}>{voice.current ? `${label} · Stop` : 'Voice'}</button>
    {sheet && createPortal(<Sheet title="Phone audio for /live" onClose={() => show(false)}>
      {label && <p role="alert">{label}</p>}
      <p>Connect, then send <code>/live</code> within 90 seconds. This session can start one call using your phone’s microphone and speaker. Audio goes directly to the session’s voice provider via WebRTC, not through the relay.</p>
      <p>Only connect to a desktop you trust. Tap Stop or leave this chat to disconnect.</p>
      <button type="button" className="button primary" onClick={start}>Allow one call</button>
    </Sheet>, document.body)}
  </>;
}
