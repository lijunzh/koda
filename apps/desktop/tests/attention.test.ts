// Notifications as Claude Code's: about a session of the list you aren't
// viewing, named by it (`main/attention.ts`).
import { describe, expect, it } from 'vitest';
import { attention, NO_ATTENTION, notification } from '../src/main/attention';

describe('notifications', () => {
  const now = attention({
    sessions: [
      { id: 'a', title: 'Fix the parser' },
      { id: 'b', title: '' },
    ],
    viewing: ['a'],
  });

  it('are about a listed session not on screen, named by it', () => {
    // On screen in the window in front: nothing to tell.
    expect(notification(now, 'a', 'Finished.', true)).toBeNull();
    // In the window, but not in front: said.
    expect(notification(now, 'a', 'Finished.', false)).toEqual({ title: 'Fix the parser', body: 'Finished.' });
    // Listed, not on screen: said even with the window in front.
    expect(notification(now, 'b', 'Finished.', true)).toEqual({ title: 'Koda', body: 'Finished.' });
  });

  it("aren't about a side chat or a sub-agent's session, which aren't listed, nor about nothing", () => {
    expect(notification(now, 'side-chat', 'Finished.', false)).toBeNull();
    expect(notification(NO_ATTENTION, 'a', 'Finished.', false)).toBeNull();
    expect(notification(now, 'b', null, false)).toBeNull();
    expect(notification(now, undefined, 'Finished.', false)).toBeNull();
  });

  it('take only ids and titles from the page', () => {
    expect(() => attention({ sessions: [{ id: 1, title: 'x' }], viewing: [] })).toThrow(/refused/);
    expect(() => attention({ sessions: [], viewing: [2] })).toThrow(/refused/);
    expect(() => attention(null)).toThrow(/refused/);
  });
});
