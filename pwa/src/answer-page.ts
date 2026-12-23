// The script of `answer.html`, which the Android app loads without a window when a notification's
// button is pressed: the pairing keys live in this origin's IndexedDB. The app posts
// `{id, desktop, token}` and gets `{id, result}`; `{ready: true}` tells it that this page listens.

import { answerPush } from './app/answer.ts';
import { KeyStore } from './app/keystore.ts';
import { dialRelay } from './app/link.ts';
import { isDesktopId } from './push.ts';

interface Bridge {
  postMessage(message: string): void;
  onmessage: ((event: { data: unknown }) => void) | null;
}

declare global {
  interface Window {
    OmpDeckAnswer?: Bridge;
  }
}

const bridge = window.OmpDeckAnswer;
if (bridge !== undefined) {
  const store = KeyStore.open();
  bridge.onmessage = ({ data }) => {
    if (typeof data !== 'string') return;
    const { id, desktop, token } = JSON.parse(data) as { id: unknown; desktop: unknown; token: unknown };
    if (!isDesktopId(desktop) || typeof token !== 'string') return;
    void store
      .then((keys) =>
        answerPush(desktop, token, {
          store: keys,
          dial: dialRelay,
          now: Date.now,
          sleep: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
        }),
      )
      .catch(() => 'failed')
      .then((result) => bridge.postMessage(JSON.stringify({ id, result })));
  };
  bridge.postMessage(JSON.stringify({ ready: true }));
}
