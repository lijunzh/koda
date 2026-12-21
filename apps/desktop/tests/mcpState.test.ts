// An MCP server's row in the `/mcp` dialog: the live startup report over the
// listing's status, in Claude Code's `/mcp` words, and why it failed
// (`McpDialog.tsx`).
import { describe, expect, it } from 'vitest';
import type { McpServerStatus } from '../src/protocol/types.gen';
import { mcpState, signButtons } from '../src/renderer/McpDialog';

const server = (runtimeStatus: McpServerStatus['runtimeStatus'], toolsError?: string): McpServerStatus =>
  ({ name: 'docs', runtimeStatus, tools: {}, resources: [], ...(toolsError ? { toolsError } : {}) }) as McpServerStatus;

describe('MCP rows', () => {
  it('reads the live startup report first', () => {
    expect(mcpState(server('notStarted'), { status: 'starting', error: null })).toEqual({ label: 'Starting…', failed: false, error: null });
    expect(mcpState(server('starting'), { status: 'ready', error: null }).label).toBe('Connected');
  });

  it('says why one failed, from the report or the listing', () => {
    expect(mcpState(server('starting'), { status: 'failed', error: 'spawn ENOENT' })).toEqual({ label: 'Failed to connect', failed: true, error: 'spawn ENOENT' });
    expect(mcpState(server('failed', 'no tools: 401'), undefined)).toEqual({ label: 'Failed to connect', failed: true, error: 'no tools: 401' });
    expect(mcpState(server('notStarted'), undefined).label).toBe('Not started');
  });

  it('offers to sign in again when a stored sign-in no longer connects, as Claude Code offers to re-authenticate', () => {
    expect(signButtons('unknown', true)).toEqual(['Sign in']);
    expect(signButtons('oAuth', false)).toEqual(['Sign out']);
    expect(signButtons('oAuth', true)).toEqual(['Sign in', 'Sign out']);
    expect(signButtons('bearerToken', true)).toEqual([]);
  });
});
