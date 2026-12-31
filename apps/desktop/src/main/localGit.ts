// Git that the app runs for itself, in a thread's folder: as Koda's own
// (`koda_git::base` in Rust), it stays on this machine, checks no signature,
// runs no hook or fsmonitor, and is found only through absolute folders, so
// that what a repository's configuration or files name doesn't run.
import { execFile } from 'node:child_process';
import path from 'node:path';

/** Settings every command gets, before its own arguments. */
const SAFE_CONFIG = [
  'safe.bareRepository=explicit',
  'alias.remote-=',
  'fetch.bundleURI=',
  'credential.helper=',
  'core.askPass=',
  'maintenance.auto=false',
  'gc.auto=0',
  'submodule.recurse=false',
  'log.showSignature=false',
  'core.hooksPath=/dev/null',
  'core.fsmonitor=',
];

/** `git`'s arguments for `args`: the settings, then `args`. */
export function localGitArgs(args: string[]): string[] {
  return [...SAFE_CONFIG.flatMap((setting) => ['-c', setting]), ...args];
}

/** The environment for it: `env` with no fetch, no prompt and only absolute folders in PATH. */
export function localGitEnv(env: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const folders = (env.PATH ?? '').split(path.delimiter).filter((folder) => path.isAbsolute(folder));
  const out: NodeJS.ProcessEnv = { ...env };
  for (const name of Object.keys(out)) {
    // Which repository, configuration or program git uses is the folder's, not the app's.
    if (name.startsWith('GIT_') || name === 'LD_LIBRARY_PATH') delete out[name];
  }
  return {
    ...out,
    PATH: folders.length ? folders.join(path.delimiter) : '/usr/bin:/bin',
    GIT_NO_LAZY_FETCH: '1',
    GIT_ALLOW_PROTOCOL: '',
    GIT_TERMINAL_PROMPT: '0',
    GIT_OPTIONAL_LOCKS: '0',
  };
}

/** Git's output for `args` in `cwd`, trimmed, or null when it fails. */
export function localGit(cwd: string, args: string[]): Promise<string | null> {
  return new Promise((resolve) =>
    execFile('git', localGitArgs(args), { cwd, timeout: 10_000, env: localGitEnv(process.env) }, (error, stdout) =>
      resolve(error ? null : stdout.trim()),
    ),
  );
}
