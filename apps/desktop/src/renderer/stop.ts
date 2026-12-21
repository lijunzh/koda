// Stopping a turn. An active goal is paused first, as Codex's TUI pauses it
// when you stop a turn, so a later resume doesn't go on with it by itself;
// `/goal resume` or Resume does.
import type { call } from './bridge';

export async function stopTurn(rpc: typeof call, sessionId: string, turnId: string): Promise<void> {
  try {
    const { goal } = await rpc('session/goal/get', { sessionId });
    if (goal?.status === 'active') await rpc('session/goal/set', { sessionId, status: 'paused' });
  } catch {
    // The turn is stopped anyway.
  }
  await rpc('turn/interrupt', { sessionId, turnId });
}
