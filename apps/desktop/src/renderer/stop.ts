// Stopping a turn pauses an active goal, as Codex's TUI does when you stop a
// turn, so a later resume doesn't go on with it by itself; `/goal resume` or
// Resume does.
import type { call } from './bridge';

/** Pause session `sessionId`'s goal if it is active. */
export async function pauseActiveGoal(rpc: typeof call, sessionId: string): Promise<void> {
  try {
    const { goal } = await rpc('session/goal/get', { sessionId });
    if (goal?.status === 'active') await rpc('session/goal/set', { sessionId, status: 'paused' });
  } catch {
    // The turn is stopped anyway.
  }
}

/** Stop the turn, then pause the goal, as Codex does: the host holds the goal once the turn is interrupted. */
export async function stopTurn(rpc: typeof call, sessionId: string, turnId: string): Promise<void> {
  const stopped = rpc('turn/interrupt', { sessionId, turnId });
  await pauseActiveGoal(rpc, sessionId);
  await stopped;
}
