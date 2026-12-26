// Stopping a turn pauses an active goal first, as Codex's TUI does.
import { describe, expect, it } from 'vitest';
import type { call } from '../src/renderer/bridge';
import { pauseActiveGoal, stopTurn } from '../src/renderer/stop';

function server(goal: { status: string } | null, failGet = false) {
  const sent: Array<[string, unknown]> = [];
  const rpc = (async (method: string, params: unknown) => {
    sent.push([method, params]);
    if (method === 'thread/goal/get') {
      if (failGet) throw new Error('no thread');
      return { goal };
    }
    return {};
  }) as unknown as typeof call;
  return { rpc, sent };
}

describe('stopTurn', () => {
  it('stops the turn, then pauses an active goal', async () => {
    const { rpc, sent } = server({ status: 'active' });
    await stopTurn(rpc, 's1', 't1');
    expect(sent).toEqual([
      ['turn/interrupt', { threadId: 's1', turnId: 't1' }],
      ['thread/goal/get', { threadId: 's1' }],
      ['thread/goal/set', { threadId: 's1', status: 'paused' }],
    ]);
  });

  it('leaves a goal that is not active, and a thread without one', async () => {
    for (const goal of [{ status: 'paused' }, { status: 'complete' }, null]) {
      const { rpc, sent } = server(goal);
      await stopTurn(rpc, 's1', 't1');
      expect(sent.map(([method]) => method)).toEqual(['turn/interrupt', 'thread/goal/get']);
    }
  });

  it('stops the turn when the goal cannot be read', async () => {
    const { rpc, sent } = server(null, true);
    await stopTurn(rpc, 's1', 't1');
    expect(sent.map(([method]) => method)).toEqual(['turn/interrupt', 'thread/goal/get']);
  });

  it('pauses alone, for an approval Esc declines', async () => {
    const { rpc, sent } = server({ status: 'active' });
    await pauseActiveGoal(rpc, 's1');
    expect(sent.map(([method]) => method)).toEqual(['thread/goal/get', 'thread/goal/set']);
  });
});
