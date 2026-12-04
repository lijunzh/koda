// An MCP server's row in the Activity panel: the live startup report over
// the listing's status, and why it failed (`SessionDetails.tsx`).
import { describe, expect, it } from 'vitest';
import type { McpServerStatus } from '../src/protocol/types.gen';
import { mcpState } from '../src/renderer/SessionDetails';

const server = (runtimeStatus: McpServerStatus['runtimeStatus'], toolsError?: string): McpServerStatus =>
  ({ name: 'docs', runtimeStatus, tools: {}, resources: [], ...(toolsError ? { toolsError } : {}) }) as McpServerStatus;

describe('MCP rows', () => {
  it('reads the live startup report first', () => {
    expect(mcpState(server('notStarted'), { status: 'starting', error: null })).toEqual({ label: 'starting…', failed: false, error: null });
    expect(mcpState(server('starting'), { status: 'ready', error: null }).label).toBe('connected');
  });

  it("says why one failed, from the report or the listing", () => {
    expect(mcpState(server('starting'), { status: 'failed', error: 'spawn ENOENT' })).toEqual({ label: 'failed', failed: true, error: 'spawn ENOENT' });
    expect(mcpState(server('failed', 'no tools: 401'), undefined)).toEqual({ label: 'failed', failed: true, error: 'no tools: 401' });
    expect(mcpState(server('notStarted'), undefined).label).toBe('not started');
  });
});
