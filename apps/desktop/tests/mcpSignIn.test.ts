// Signing in to an MCP server from the app: the main process opens only a
// web address the server gives (`main/mcp.ts`).
import { describe, expect, it } from 'vitest';
import { mcpSignIn } from '../src/main/mcp';

describe('MCP sign-in', () => {
  it("opens the server's sign-in page, and nothing that isn't a web address", async () => {
    const opened: string[] = [];
    const deps = (url: unknown) => ({
      request: async () => ({ authorizationUrl: url }),
      openExternal: async (u: string) => void opened.push(u),
    });
    await mcpSignIn(deps('https://auth.example.com/authorize?x=1'), 'linear');
    expect(opened).toEqual(['https://auth.example.com/authorize?x=1']);
    await expect(mcpSignIn(deps('file:///etc/passwd'), 'linear')).rejects.toThrow(/web address/);
    await expect(mcpSignIn(deps('https://x'), '')).rejects.toThrow(/refused/);
    expect(opened).toHaveLength(1);
  });
});
