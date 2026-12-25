// The session's MCP servers in the Activity panel, as Claude Code's desktop
// app lists a session's connectors: names, the first few until Show more. A
// server that isn't working says so, and comes first so it is never behind
// Show more. A click opens the MCP servers dialog at that server.
import { useEffect, useState } from 'react';
import type { McpAuthStatus, McpServerStatus } from '../protocol/types.gen';
import { call } from './bridge';
import { ServerIcon } from './Icons';
import { mcpState, signButtons } from './McpDialog';
import type { McpStartup } from './transcript';

/** How many show before Show more, as in Claude's. */
const FIRST = 3;

export interface McpRow {
  name: string;
  /** What is wrong, in a word or two; null when nothing is. */
  problem: string | null;
}

/** The card's rows: servers with a problem first, each group in the server's order. */
export function mcpRows(
  servers: readonly McpServerStatus[],
  startup: Record<string, McpStartup> | undefined,
  auth: Record<string, McpAuthStatus | undefined>,
): McpRow[] {
  const rows = servers.map((server) => {
    const { label, failed } = mcpState(server, startup?.[server.name]);
    const signIn = failed && signButtons(auth[server.name], failed).includes('Sign in');
    return { name: server.name, problem: signIn ? 'Sign in' : failed ? label : null };
  });
  return [...rows.filter((row) => row.problem), ...rows.filter((row) => !row.problem)];
}

export function McpCard({
  sessionId,
  startup,
  onOpen,
}: {
  sessionId: string;
  /** The servers' startup as last reported: the card lists them again as it changes. */
  startup: Record<string, McpStartup> | undefined;
  onOpen(name: string): void;
}) {
  const [servers, setServers] = useState<McpServerStatus[]>([]);
  const [auth, setAuth] = useState<Record<string, McpAuthStatus | undefined>>({});
  const [all, setAll] = useState(false);
  const startupKey = JSON.stringify(startup ?? {});
  useEffect(() => {
    let live = true;
    call('mcpServerStatus/list', { sessionId }).then(
      (answer) => live && setServers(answer.data ?? []),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [sessionId, startupKey]);
  // How a server signs in is only in the configured listing: asked for once one has failed.
  const anyFailed = servers.some((server) => mcpState(server, startup?.[server.name]).failed);
  useEffect(() => {
    if (!anyFailed) return;
    let live = true;
    call('mcpServerStatus/list', {}).then(
      (answer) => live && setAuth(Object.fromEntries((answer.data ?? []).map((s) => [s.name, s.authStatus ?? undefined]))),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [anyFailed, startupKey]);
  if (!servers.length) return null;
  const rows = mcpRows(servers, startup, auth);
  return (
    <section className="card" data-testid="mcp-card">
      <h2>MCP servers</h2>
      {(all ? rows : rows.slice(0, FIRST)).map((row) => (
        <button key={row.name} className="env-row" title={`${row.name}: open MCP servers`} onClick={() => onOpen(row.name)}>
          <ServerIcon />
          <span className="path">{row.name}</span>
          {row.problem && <span className="env-side failed">{row.problem}</span>}
        </button>
      ))}
      {rows.length > FIRST && (
        <button className="env-more" aria-expanded={all} onClick={() => setAll(!all)}>
          {all ? 'Show less' : 'Show more'}
        </button>
      )}
    </section>
  );
}
