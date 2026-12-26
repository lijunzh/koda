// The session's MCP servers, as Claude Code's desktop app shows them: `/mcp`
// in the prompt box opens an "MCP servers" dialog, each server with its
// state and **View details**, and **Reconnect** where it isn't connected.
// Sign in starts a server's OAuth sign-in in the browser; Sign out forgets
// it, as Claude's `/mcp` has "Clear authentication". Adding and removing
// servers stays with `koda mcp` in a terminal, as the TUI says.
import { useEffect, useState } from 'react';
import type { McpAuthStatus, McpServerStatus } from '../protocol/types.gen';
import { call } from './bridge';
import type { McpStartup } from './transcript';
import { useDialog } from './useDialog';

/** How to add and remove servers, in the TUI's words. */
const MANAGE = ['koda mcp add <name> -- <command> [args...]', 'koda mcp add <name> --url <url> [--bearer-token-env-var <VAR>]', 'koda mcp remove <name>'];

/**
 * How a server's row reads: the live startup report when there is one,
 * else the listing's status, as Claude's `/mcp` words it; a failure's reason
 * under its name.
 */
/**
 * The sign-in buttons a server's row offers: Sign in when Koda holds no
 * sign-in, and also when the one it holds no longer gets it connected, as
 * Claude Code offers to re-authenticate; Sign out while it holds one.
 */
export function signButtons(signs: McpAuthStatus | undefined, failed: boolean): Array<'Sign in' | 'Sign out'> {
  if (signs === 'unknown') return ['Sign in'];
  if (signs === 'oAuth') return failed ? ['Sign in', 'Sign out'] : ['Sign out'];
  return [];
}

export function mcpState(server: McpServerStatus, startup: McpStartup | undefined): { label: string; failed: boolean; error: string | null } {
  const status = startup?.status ?? server.runtimeStatus;
  const label =
    status === 'ready' || status === 'connected'
      ? 'Connected'
      : status === 'starting'
        ? 'Starting…'
        : status === 'failed'
          ? 'Failed to connect'
          : status === 'cancelled'
            ? 'Stopped'
            : 'Not started';
  const failed = status === 'failed';
  return { label, failed, error: failed ? (startup?.error ?? server.toolsError ?? null) : null };
}

interface Props {
  sessionId: string;
  /** The session's servers' startup as last reported, to list them again as they change. */
  startup: Record<string, McpStartup> | undefined;
  /** `/mcp verbose`: every server's details open. */
  verbose?: boolean;
  /** A server picked in the Activity panel: its details open. */
  server?: string;
  onClose(): void;
}

export function McpDialog({ sessionId, startup, verbose, server: picked, onClose }: Props) {
  const [servers, setServers] = useState<McpServerStatus[] | null>(null);
  const [auth, setAuth] = useState<Record<string, McpAuthStatus | undefined>>({});
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set(picked ? [picked] : []));
  const [status, setStatus] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  const dialog = useDialog(onClose);
  const startupKey = JSON.stringify(startup ?? {});
  useEffect(() => {
    let live = true;
    // The session's servers as they run, and how each signs in (which only
    // the configured listing says).
    Promise.all([call('mcpServerStatus/list', { sessionId }), call('mcpServerStatus/list', {})]).then(
      ([running, configured]) => {
        if (!live) return;
        setServers(running.data ?? []);
        setAuth(Object.fromEntries((configured.data ?? []).map((s) => [s.name, s.authStatus ?? undefined])));
        if (verbose) setOpen(new Set((running.data ?? []).map((s) => s.name)));
      },
      (e: Error) => live && setStatus(e.message),
    );
    return () => {
      live = false;
    };
  }, [sessionId, startupKey, tick, verbose]);
  const reconnect = () => {
    setStatus('Reconnecting…');
    call('config/mcpServer/reload', {}).then(
      () => {
        setStatus('Reloaded: changed and failed servers start again.');
        setTick((t) => t + 1);
      },
      (e: Error) => setStatus(`Couldn't reconnect: ${e.message}`),
    );
  };
  const signIn = (name: string) =>
    window.koda.mcpSignIn(name).then(
      () => setStatus(`Finish signing in to ${name} in your browser.`),
      (e: Error) => setStatus(`Couldn't sign in to ${name}: ${e.message}`),
    );
  const signOut = (name: string) =>
    call('mcpServer/oauth/logout', { name }).then(
      () => {
        setStatus(`Signed out of ${name}.`);
        setTick((t) => t + 1);
      },
      (e: Error) => setStatus(e.message),
    );
  const toggle = (name: string) =>
    setOpen((was) => {
      const next = new Set(was);
      if (!next.delete(name)) next.add(name);
      return next;
    });
  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={dialog} tabIndex={-1} className="mcp-dialog" role="dialog" aria-modal="true" aria-label="MCP servers" data-testid="mcp-dialog">
        <header>
          <strong>MCP servers</strong>
          <button onClick={onClose}>Close</button>
        </header>
        <div className="mcp-body">
          {servers && servers.length === 0 && (
            <div className="meta">
              <p>No MCP servers are configured. Add them from a terminal:</p>
              <pre>{MANAGE.join('\n')}</pre>
            </div>
          )}
          <ul className="mcp-list">
            {(servers ?? []).map((server) => {
              const { label, failed, error } = mcpState(server, startup?.[server.name]);
              const tools = Object.keys(server.tools ?? {});
              const signs = auth[server.name];
              return (
                <li key={server.name} data-testid="mcp-server">
                  <div className="card-row between">
                    <span>
                      <strong>{server.name}</strong>{' '}
                      <span className={failed ? 'meta failed' : 'meta'}>
                        {label}
                        {label === 'Connected' && ` · ${tools.length} tool${tools.length === 1 ? '' : 's'}`}
                      </span>
                    </span>
                    <span className="actions">
                      {signButtons(signs, failed).map((button) => (
                        <button key={button} onClick={() => void (button === 'Sign in' ? signIn(server.name) : signOut(server.name))}>
                          {button}
                        </button>
                      ))}
                      {label !== 'Connected' && label !== 'Starting…' && <button onClick={reconnect}>Reconnect</button>}
                      <button onClick={() => toggle(server.name)}>{open.has(server.name) ? 'Hide details' : 'View details'}</button>
                    </span>
                  </div>
                  {error && <p className="mcp-error">{error}</p>}
                  {open.has(server.name) && (
                    <div className="mcp-details meta">
                      {tools.length ? <p>Tools: {tools.join(', ')}</p> : <p>No tools.</p>}
                      {server.resources?.length ? <p>Resources: {server.resources.length}</p> : null}
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        </div>
        {status && <p className="meta mcp-status">{status}</p>}
      </div>
    </div>
  );
}
