// Text the model wrote goes out without the mark that says the user typed it:
// Koda opens a web address in typed text without asking.
import { expect, it, vi } from 'vitest';

const sent = vi.hoisted(() => [] as unknown[]);
vi.mock('../src/renderer/bridge', () => ({
  call: (_method: string, params: { input: unknown }) => {
    sent.push(params.input);
    return Promise.resolve({});
  },
}));

import { inputFor } from '../src/renderer/attach';
import { sendText } from '../src/renderer/codeReview';

it('marks what the prompt box sends as typed, and a review finding not', async () => {
  expect(inputFor('read https://example.com', [], [])).toEqual([{ type: 'text', text: 'read https://example.com', typed: true }]);
  await sendText('s', null, 'Fix this: see https://example.com');
  expect(sent).toEqual([[{ type: 'text', text: 'Fix this: see https://example.com' }]]);
});
