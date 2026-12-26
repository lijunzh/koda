// Notifications as Claude Code's: about a thread of the list you aren't
// viewing, named by it (`main/attention.ts`).
import { describe, expect, it } from 'vitest';
import { attention, NO_ATTENTION, notification, OffScreen } from '../src/main/attention';

describe('notifications', () => {
  const now = attention({
    threads: [
      { id: 'a', title: 'Fix the parser' },
      { id: 'b', title: '' },
    ],
    viewing: ['a'],
  });

  it('are about a listed thread not on screen, named by it', () => {
    // On screen in the window in front: nothing to tell.
    expect(notification(now, 'a', 'Finished.', true)).toBeNull();
    // In the window, but not in front: said.
    expect(notification(now, 'a', 'Finished.', false)).toEqual({ title: 'Fix the parser', body: 'Finished.' });
    // Listed, not on screen: said even with the window in front.
    expect(notification(now, 'b', 'Finished.', true)).toEqual({ title: 'Koda', body: 'Finished.' });
  });

  it("aren't about a side chat or a sub-agent's thread, which aren't listed, nor about nothing", () => {
    expect(notification(now, 'side-chat', 'Finished.', false)).toBeNull();
    expect(notification(NO_ATTENTION, 'a', 'Finished.', false)).toBeNull();
    expect(notification(now, 'b', null, false)).toBeNull();
    expect(notification(now, undefined, 'Finished.', false)).toBeNull();
  });

  it('say of a thread off screen, by its status alone, that it waits or has finished, once', () => {
    const away = new OffScreen();
    const status = (threadId: string, status: object) => away.notice({ method: 'thread/status/changed', params: { threadId, status } });
    const active = (...activeFlags: string[]) => ({ type: 'active', activeFlags });
    // A thread at work in a terminal, never opened here.
    expect(status('t', active())).toBeNull();
    expect(status('t', { type: 'idle' })).toBeNull();
    const viewed = (active: boolean) =>
      attention({ threads: [{ id: 'b', title: 'B', active }, { id: 'c', title: 'C' }], viewing: ['b', 'c'] });
    away.viewing(viewed(false));
    // Opened, not finished: nothing ran.
    expect(status('b', { type: 'idle' })).toBeNull();
    expect(status('b', active())).toBeNull();
    expect(status('b', active('waitingOnApproval'))).toBe('Koda needs your input.');
    expect(status('b', active('waitingOnApproval'))).toBeNull();
    expect(status('b', active())).toBeNull();
    expect(status('b', active('waitingOnUserInput'))).toBe('Koda needs your input.');
    // At work since before the app started, seen, and left.
    const later = new OffScreen();
    later.viewing(viewed(true));
    expect(later.notice({ method: 'thread/status/changed', params: { threadId: 'b', status: { type: 'idle' } } })).toBe('Finished.');
    // Another thread's is its own.
    expect(status('c', { type: 'idle' })).toBeNull();
    expect(status('b', { type: 'idle' })).toBe('Finished.');
    expect(status('b', { type: 'idle' })).toBeNull();
    expect(away.notice({ method: 'turn/completed', params: { threadId: 'b' } })).toBeNull();
  });

  it('take only ids and titles from the page', () => {
    expect(() => attention({ threads: [{ id: 1, title: 'x' }], viewing: [] })).toThrow(/refused/);
    expect(() => attention({ threads: [], viewing: [2] })).toThrow(/refused/);
    expect(() => attention(null)).toThrow(/refused/);
  });
});
