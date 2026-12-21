// Stopping a turn pauses an active goal first, as Codex's TUI does.
import { describe, expect, it } from 'vitest';
import type { call } from '../src/renderer/bridge';
import { stopTurn } from '../src/renderer/stop';

function server(goal: { status: string } | null, failGet = false) {
  const sent: Array<[string, unknown]> = [];
  const rpc = (async (method: string, params: unknown) => {
    sent.push([method, params]);
    if (method === 'session/goal/get') {
      if (failGet) throw new Error('no session');
      return { goal };
    }
    return {};
  }) as unknown as typeof call;
  return { rpc, sent };
}

describe('stopTurn', () => {
  it('pauses an active goal, then stops the turn', async () => {
    const { rpc, sent } = server({ status: 'active' });
    await stopTurn(rpc, 's1', 't1');
    expect(sent).toEqual([
      ['session/goal/get', { sessionId: 's1' }],
      ['session/goal/set', { sessionId: 's1', status: 'paused' }],
      ['turn/interrupt', { sessionId: 's1', turnId: 't1' }],
    ]);
  });

  it('leaves a goal that is not active, and a session without one', async () => {
    for (const goal of [{ status: 'paused' }, { status: 'complete' }, null]) {
      const { rpc, sent } = server(goal);
      await stopTurn(rpc, 's1', 't1');
      expect(sent.map(([method]) => method)).toEqual(['session/goal/get', 'turn/interrupt']);
    }
  });

  it('stops the turn when the goal cannot be read', async () => {
    const { rpc, sent } = server(null, true);
    await stopTurn(rpc, 's1', 't1');
    expect(sent.map(([method]) => method)).toEqual(['session/goal/get', 'turn/interrupt']);
  });
});
