// An MCP server's row in the `/mcp` dialog: the live startup report over the
// listing's status, in Claude Code's `/mcp` words, and why it failed
// (`McpDialog.tsx`).
import { describe, expect, it } from 'vitest';
import type { McpServerStatus } from '../src/protocol/types.gen';
import { mcpRows } from '../src/renderer/McpCard';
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

describe("the Activity panel's servers", () => {
  it('come with a problem first, and say what it is', () => {
    const server = (name: string, runtimeStatus: string) => ({ name, runtimeStatus, tools: {} }) as unknown as McpServerStatus;
    const servers = [server('maps', 'connected'), server('files', 'connected'), server('mail', 'failed'), server('db', 'starting')];
    const startup = { db: { status: 'failed', error: 'no such host' } } as unknown as Parameters<typeof mcpRows>[1];
    expect(mcpRows(servers, startup, { mail: 'unknown' })).toEqual([
      { name: 'mail', problem: 'Sign in' },
      { name: 'db', problem: 'Failed to connect' },
      { name: 'maps', problem: null },
      { name: 'files', problem: null },
    ]);
  });
});
