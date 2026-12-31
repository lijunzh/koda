// Git the app runs for itself (`main/localGit.ts`): what a repository's
// configuration or files name doesn't run.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { localGit, localGitEnv } from '../src/main/localGit';

const made: string[] = [];
afterEach(() => {
  for (const dir of made.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

/** A repository whose configuration names a program that writes a marker. */
function repository(): { repo: string; marker: string; program: string } {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'koda-local-git-'));
  made.push(root);
  const repo = path.join(root, 'repo');
  fs.mkdirSync(repo);
  const marker = path.join(root, 'ran');
  const program = path.join(root, 'program.sh');
  fs.writeFileSync(program, `#!/bin/sh\necho "$0 $*" >> ${marker}\ncat\n`, { mode: 0o755 });
  const git = (...args: string[]) =>
    execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd: repo, encoding: 'utf8' }).trim();
  git('init', '-q', '-b', 'main');
  git('commit', '-q', '--allow-empty', '-m', 'first');
  // A commit that looks signed, so that showing signatures runs the program.
  const tree = git('rev-parse', 'HEAD^{tree}');
  const parent = git('rev-parse', 'HEAD');
  const body =
    `tree ${tree}\nparent ${parent}\nauthor t <t@t> 1700000000 +0000\ncommitter t <t@t> 1700000000 +0000\n` +
    'gpgsig -----BEGIN PGP SIGNATURE-----\n \n x\n -----END PGP SIGNATURE-----\n\nsigned\n';
  const signed = execFileSync('git', ['hash-object', '-t', 'commit', '-w', '--stdin'], { cwd: repo, input: body, encoding: 'utf8' }).trim();
  git('update-ref', 'refs/heads/main', signed);
  git('config', 'log.showSignature', 'true');
  git('config', 'gpg.program', program);
  return { repo, marker, program };
}

describe("the app's own git", () => {
  it('checks no signature the configuration asks for', async () => {
    const { repo, marker } = repository();
    // The control: plain git runs it.
    execFileSync('git', ['log', '-1', '--format=%s'], { cwd: repo });
    expect(fs.existsSync(marker)).toBe(true);
    fs.rmSync(marker);

    expect(await localGit(repo, ['log', '-1', '--format=%s'])).toBe('signed');
    expect(fs.existsSync(marker)).toBe(false);
  });

  it("doesn't run a git that is in the repository", async () => {
    const { repo, marker } = repository();
    fs.writeFileSync(path.join(repo, 'git'), `#!/bin/sh\necho ran >> ${marker}\n`, { mode: 0o755 });
    const saved = process.env.PATH;
    process.env.PATH = `.:${saved}`;
    try {
      expect(await localGit(repo, ['rev-parse', '--is-inside-work-tree'])).toBe('true');
    } finally {
      process.env.PATH = saved;
    }
    expect(fs.existsSync(marker)).toBe(false);
  });

  it('fetches nothing and takes no repository or settings from the app', () => {
    const env = localGitEnv({ PATH: `:.:rel:/usr/bin`, GIT_DIR: '/elsewhere', GIT_SSH_COMMAND: 'x', HOME: '/h' });
    expect(env.PATH).toBe('/usr/bin');
    expect(env.GIT_DIR).toBeUndefined();
    expect(env.GIT_SSH_COMMAND).toBeUndefined();
    expect(env.GIT_NO_LAZY_FETCH).toBe('1');
    expect(env.GIT_ALLOW_PROTOCOL).toBe('');
    expect(env.HOME).toBe('/h');
    expect(localGitEnv({ PATH: '.' }).PATH).toBe('/usr/bin:/bin');
  });
});
