// Joining a thread that Koda is opening by itself: after an update the server
// goes on with the background agents it cut off, and refuses to open their
// thread for a client while it does. The answer says to try again, so this
// does, as the terminal does (`koda-client/src/reconnect.rs`).
import type { Thread } from '../protocol/types.gen';
import { call } from './bridge';

/** How that refusal begins: `REOPENING` in `koda-protocol/src/thread.rs`. */
export const REOPENING = 'Koda is opening this thread to go on with its background agents,';
/** Between two tries, and how long they go on: the terminal's two minutes. */
const AGAIN_MS = 2000;
const FOR_MS = 120_000;

/** Join thread `threadId`; tried again while Koda is opening it and `wanted` says that somebody waits. */
export async function join(threadId: string, wanted: () => boolean): Promise<Thread> {
  const until = Date.now() + FOR_MS;
  for (;;) {
    try {
      return (await call('thread/resume', { threadId })).thread;
    } catch (e) {
      if (!(e as Error).message.includes(REOPENING) || Date.now() >= until) throw e;
      await new Promise((again) => setTimeout(again, AGAIN_MS));
      if (!wanted()) throw e;
    }
  }
}
