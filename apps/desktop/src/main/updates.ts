// Koda installed past this app, as after `brew upgrade koda`: the `koda` on
// the user's PATH, the one Homebrew upgrades, answers `--version` with a
// newer release than the app's own. The window then offers to restart, and
// restarting quits the app and runs that `koda app`, which puts the new app
// in place and opens it (see "Updates and the server" in Koda's docs). The
// app's own `koda` (inside the bundle) is never the one asked: it is the
// app's version by construction.
import { execFile, spawn } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { compareVersions } from './server';

/** A `koda` newer than the app, and its version. */
export interface Installed {
  koda: string;
  version: string;
}

/**
 * Checks closer together than this, other than a forced one, reuse the last
 * answer: `koda --version` is quick, so this only spares a window brought to
 * the front again and again.
 */
const MIN_GAP_MS = 10_000;
/** How long `koda --version` may take. */
const VERSION_TIMEOUT_MS = 5000;

/** The version in `koda --version`'s answer (`koda 0.8.5`), or null. */
export function parseVersion(stdout: string): string | null {
  return /^koda (\S+)/m.exec(stdout)?.[1] ?? null;
}

/** `koda --version`, or null if it can't be run or read. */
export function versionOf(koda: string): Promise<string | null> {
  return new Promise((resolve) => {
    execFile(koda, ['--version'], { timeout: VERSION_TIMEOUT_MS, encoding: 'utf8' }, (error, stdout) =>
      resolve(error ? null : parseVersion(stdout)),
    );
  });
}

export interface UpdateDeps {
  appVersion: string;
  /** The `koda` on the user's PATH; null if none. */
  find: () => string | null;
  version?: (koda: string) => Promise<string | null>;
  now?: () => number;
}

/** Emits `installed` (an `Installed`) when a newer Koda is first found, and again for a newer one still. */
export class Updates extends EventEmitter {
  private found: Installed | null = null;
  private checkedAt = -Infinity;
  private running?: Promise<Installed | null>;

  /** Changed by the app's tests, to stand in a `koda` of their own. */
  constructor(readonly deps: UpdateDeps) {
    super();
  }

  /** The newer Koda found by the last check, if any. */
  get installed(): Installed | null {
    return this.found;
  }

  /** Ask the `koda` on PATH its version, unless asked within the last ten seconds and not `force`d. */
  check(force = false): Promise<Installed | null> {
    if (this.running) return this.running;
    const now = this.deps.now?.() ?? Date.now();
    if (!force && now - this.checkedAt < MIN_GAP_MS) return Promise.resolve(this.found);
    this.checkedAt = now;
    this.running = this.ask().finally(() => (this.running = undefined));
    return this.running;
  }

  private async ask(): Promise<Installed | null> {
    const koda = this.deps.find();
    const version = koda ? await (this.deps.version ?? versionOf)(koda) : null;
    const newer = koda && version && compareVersions(version, this.deps.appVersion) === 'newer';
    const before = this.found;
    // Gone back (a downgrade, or the formula removed): nothing to offer.
    this.found = newer ? { koda, version } : null;
    if (this.found && this.found.version !== before?.version) this.emit('installed', this.found);
    return this.found;
  }
}

// Wait up to a minute for the app (`$1`) to have quit, then run `$2 app`:
// while the old app runs, `open` would only bring it to the front.
const WAIT_THEN_OPEN =
  'i=0; while kill -0 "$1" 2>/dev/null; do i=$((i+1)); [ "$i" -ge 300 ] && exit 1; sleep 0.2; done; exec "$2" app';

/**
 * Open the installed Koda's app once process `pid` (this app) has quit: a
 * detached shell waits for it, then runs `koda app`. The caller quits.
 */
export function openOnceQuit(koda: string, pid: number, env: NodeJS.ProcessEnv): void {
  const child = spawn('/bin/sh', ['-c', WAIT_THEN_OPEN, 'koda-restart', String(pid), koda], {
    detached: true,
    stdio: 'ignore',
    env,
  });
  child.unref();
}
