// Whether Koda's server starts at login, for the offer under the scheduled
// jobs: without it, nothing runs after a restart until Koda is opened. `koda
// serve --install` makes the service (`koda-client/src/launchd.rs`), which is
// a Mac's only.
import { execFile } from 'node:child_process';
import { existsSync } from 'node:fs';
import path from 'node:path';

/** The service's property list, by its label. */
const PLIST = 'Library/LaunchAgents/io.github.lijunzh.koda.serve.plist';

export interface LoginStartDeps {
  platform: NodeJS.Platform;
  env: NodeJS.ProcessEnv;
  /** The `koda` to install; `null` when none was found. */
  koda: string | null;
}

/** Whether it can be offered: on a Mac that has no such service yet. */
export function canStartAtLogin(deps: LoginStartDeps): boolean {
  return deps.platform === 'darwin' && deps.koda !== null && !!deps.env.HOME && !existsSync(path.join(deps.env.HOME, PLIST));
}

/** Have the server start at login from now on. */
export function startAtLogin(deps: LoginStartDeps): Promise<void> {
  if (!canStartAtLogin(deps)) return Promise.reject(new Error('Koda starts at login already, or can’t here.'));
  return new Promise((resolve, reject) =>
    execFile(deps.koda as string, ['serve', '--install'], { env: deps.env, timeout: 60_000 }, (error, _stdout, stderr) =>
      error ? reject(new Error(stderr.trim() || error.message)) : resolve(),
    ),
  );
}
