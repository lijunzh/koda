// Signing in to an MCP server, for the app's `/mcp` dialog. The main process
// asks the server for the sign-in page (`mcpServer/oauth/login`, Codex's) and
// opens it in the browser itself, so the page never handles the address:
// only a web address opens, as the window's own links do. The server waits
// for the browser's answer and says `mcpServer/oauthLogin/completed`.
export interface McpSignInDeps {
  request(method: string, params: unknown): Promise<unknown>;
  openExternal(url: string): Promise<void>;
}

export async function mcpSignIn(deps: McpSignInDeps, name: unknown): Promise<void> {
  if (typeof name !== 'string' || !name) throw new Error('refused: a server name');
  const answer = (await deps.request('mcpServer/oauth/login', { name })) as { authorizationUrl?: unknown };
  const url = answer.authorizationUrl;
  if (typeof url !== 'string' || !/^https?:\/\//.test(url)) throw new Error("the server's sign-in page isn't a web address");
  await deps.openExternal(url);
}
