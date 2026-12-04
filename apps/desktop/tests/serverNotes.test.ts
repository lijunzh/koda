// What the server says that belongs to no session: shown over the panes
// until dismissed (`renderer/serverNotes.ts`).
import { describe, expect, it } from 'vitest';
import { dismissed, NO_NOTES, withServerNotes } from '../src/renderer/serverNotes';

const msg = (method: string, params: object) => ({ jsonrpc: '2.0' as const, method, params });

describe('server notes', () => {
  it('shows config warnings with their file and details, and warnings about no session', () => {
    const state = withServerNotes(NO_NOTES, [
      msg('configWarning', { summary: 'Unknown key `modle`', path: '/c/config.toml', details: 'line 3' }),
      msg('warning', { message: 'claude-opus-6 is out; this Koda knows up to 5.5' }),
      msg('warning', { sessionId: 's1', message: "a session's own, shown in its conversation" }),
    ]);
    expect(state.shown).toEqual([
      { tone: 'warn', text: 'Unknown key `modle` (/c/config.toml)', details: 'line 3' },
      { tone: 'warn', text: 'claude-opus-6 is out; this Koda knows up to 5.5' },
    ]);
  });

  it("says how an MCP sign-in ended", () => {
    const state = withServerNotes(NO_NOTES, [
      msg('mcpServer/oauthLogin/completed', { name: 'linear', success: true }),
      msg('mcpServer/oauthLogin/completed', { name: 'jira', success: false, error: 'denied' }),
    ]);
    expect(state.shown.map((n) => `${n.tone}:${n.text}`)).toEqual([
      'ok:Signed in to linear.',
      'warn:Signing in to jira failed: denied',
    ]);
  });

  it('shows a note once, and a dismissed one not again (a reconnect says config warnings again)', () => {
    const warn = msg('configWarning', { summary: 'Unknown key `modle`' });
    let state = withServerNotes(NO_NOTES, [warn, warn]);
    expect(state.shown).toHaveLength(1);
    state = dismissed(state, 'Unknown key `modle`');
    expect(withServerNotes(state, [warn]).shown).toEqual([]);
    expect(withServerNotes(state, [])).toBe(state);
  });
});
