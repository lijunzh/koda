// What a thread asks, once the window leaves it: whether it is answered isn't
// heard any more, and joining it again brings what still waits.
import { expect, it } from 'vitest';
import { unasked, withoutThread, withRequests } from '../src/renderer/requests';

const ask = (id: number, threadId = 's1') => ({
  jsonrpc: '2.0' as const,
  id,
  method: 'item/toolCall/requestApproval',
  params: { threadId, tool: 'Bash', detail: 'rm -f a' },
});

it('forgets the requests of the thread that is left, and only its', () => {
  const pending = withRequests([], [ask(1), ask(2, 's2')]);
  expect(withoutThread(pending, 's1').map((p) => p.id)).toEqual([2]);
  expect(withoutThread(pending, 's3')).toBe(pending);
  // One still on its way too, and nothing else the thread says.
  const batch = [ask(3), ask(4, 's2'), { jsonrpc: '2.0' as const, method: 'turn/started', params: { threadId: 's1' } }];
  expect(unasked(batch, 's1')).toEqual(batch.slice(1));
});
