import type { ServerStatus } from './bridge';

function sessions(n: number) {
  return n === 1 ? '1 session' : `${n} sessions`;
}

/** What the server's state means while the app can't use it, and the user's choices, as the TUI asks them. */
export function ServerLine({ status }: { status: ServerStatus | null }) {
  if (!status || status.state === 'starting') return <p>Starting Koda's server…</p>;
  switch (status.state) {
    case 'connected':
      return (
        <p data-testid="connected">
          Connected to Koda {status.serverVersion} at <code>{status.socket}</code>.
        </p>
      );
    case 'reconnecting':
      return (
        <p className="problem" data-testid="reconnecting">
          Lost Koda's server; reconnecting… <span className="detail">{status.error}</span>
        </p>
      );
    case 'busy':
      return (
        <div className="banner" data-testid="busy">
          <p>
            Koda was updated to {status.appVersion}. Its server still runs {status.serverVersion}, with{' '}
            {sessions(status.working)} working (a turn, or background agents or commands, running). Working sessions
            aren't interrupted unless you say so.
          </p>
          <div className="actions">
            <button onClick={() => void window.koda.replaceServer('wait')}>Wait for them, then restart it</button>
            {!status.draining && (
              <button onClick={() => void window.koda.replaceServer('stop')}>
                Restart it now (their work stops)
              </button>
            )}
          </div>
        </div>
      );
    case 'waiting':
      return (
        <p data-testid="waiting">
          Waiting for the work in {sessions(status.working)} to finish before Koda's server restarts (background work
          gets a minute)…
        </p>
      );
    case 'updated':
      return (
        <div className="banner" data-testid="updated">
          <p>
            Koda was updated to {status.version}; this window is {status.appVersion}.
          </p>
          <div className="actions">
            <button onClick={() => void window.koda.relaunch()}>Restart now</button>
          </div>
        </div>
      );
    case 'noKoda':
      return (
        <div className="banner problem" data-testid="no-koda">
          <p>
            No <code>koda</code> was found on your shell's PATH. Install it (<code>brew tap lijunzh/koda</code>, then{' '}
            <code>brew install koda</code>), then try again.
          </p>
          <div className="actions">
            <button onClick={() => void window.koda.retry()}>Try again</button>
          </div>
        </div>
      );
    case 'unreachable':
      return (
        <div className="banner problem" data-testid="unreachable">
          <p>Koda's server couldn't be started or reached.</p>
          <p className="detail">{status.error}</p>
          <div className="actions">
            <button onClick={() => void window.koda.retry()}>Try again</button>
          </div>
        </div>
      );
  }
}

/**
 * A newer Koda is installed (`brew upgrade koda`) while this window runs an
 * older one: it keeps working, and offers to restart into the new version,
 * which then replaces the server, asking first if turns are running.
 */
export function UpdateBanner({ version, appVersion, onLater }: { version: string; appVersion: string; onLater(): void }) {
  return (
    <div className="banner" data-testid="update">
      <p>
        Koda {version} is installed; this window is {appVersion}. Restart to use it. If turns are running, the new
        version asks before it restarts Koda's server.
      </p>
      <div className="actions">
        <button className="primary" onClick={() => void window.koda.relaunch()}>
          Restart now
        </button>
        <button onClick={onLater}>Later</button>
      </div>
    </div>
  );
}
