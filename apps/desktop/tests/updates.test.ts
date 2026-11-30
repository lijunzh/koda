// A newer Koda installed while the app runs (`brew upgrade koda`): found by
// asking the `koda` on PATH its version, and opened by `koda app` once the
// app has quit.
import { spawn } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { openOnceQuit, parseVersion, Updates, versionOf } from '../src/main/updates';
import { scratch, script } from './helpers';

const until = async (ok: () => boolean, ms = 10_000) => {
  const end = Date.now() + ms;
  while (!ok()) {
    if (Date.now() > end) throw new Error('timed out');
    await new Promise((r) => setTimeout(r, 50));
  }
};

describe('updates', () => {
  it("reads koda --version's answer", async () => {
    expect(parseVersion('koda 0.8.5\n')).toBe('0.8.5');
    expect(parseVersion('warning: something\nkoda 0.9.0-rc.1\n')).toBe('0.9.0-rc.1');
    expect(parseVersion('Koda version 1')).toBeNull();
    const dir = scratch();
    expect(await versionOf(script(dir, 'koda', 'echo "koda 0.8.5"'))).toBe('0.8.5');
    expect(await versionOf(script(dir, 'broken', 'exit 1'))).toBeNull();
    expect(await versionOf(path.join(dir, 'missing'))).toBeNull();
  });

  it('offers only a newer Koda, once per version', async () => {
    let installed = '0.8.4';
    let now = 0;
    const updates = new Updates({
      appVersion: '0.8.4',
      find: () => '/opt/homebrew/bin/koda',
      version: async () => installed,
      now: () => now,
    });
    const offered: string[] = [];
    updates.on('installed', (found) => offered.push(found.version));

    expect(await updates.check()).toBeNull();
    installed = '0.8.5';
    // Within ten seconds of the last look, the last answer stands unless forced.
    now = 5_000;
    expect(await updates.check()).toBeNull();
    expect(await updates.check(true)).toEqual({ koda: '/opt/homebrew/bin/koda', version: '0.8.5' });
    now = 200_000;
    expect((await updates.check())?.version).toBe('0.8.5');
    installed = '0.9.0';
    expect((await updates.check(true))?.version).toBe('0.9.0');
    expect(offered).toEqual(['0.8.5', '0.9.0']);

    // Older, or another build of the app's own release, is nothing to offer.
    installed = '0.8.3';
    expect(await updates.check(true)).toBeNull();
    installed = '0.8.4-dev';
    expect(await updates.check(true)).toBeNull();
    expect(updates.installed).toBeNull();
  });

  it('offers nothing without a koda on PATH', async () => {
    const updates = new Updates({ appVersion: '0.8.4', find: () => null, version: async () => '9.9.9' });
    expect(await updates.check(true)).toBeNull();
  });

  it('asks once while a look is under way', async () => {
    let asked = 0;
    const updates = new Updates({
      appVersion: '0.8.4',
      find: () => 'koda',
      version: async () => {
        asked++;
        await new Promise((r) => setTimeout(r, 50));
        return '0.8.5';
      },
    });
    const [a, b] = await Promise.all([updates.check(true), updates.check(true)]);
    expect(a).toEqual(b);
    expect(asked).toBe(1);
  });

  it('runs koda app only once the app has quit', async () => {
    const dir = scratch();
    const ran = path.join(dir, 'ran');
    const koda = script(dir, 'koda', `echo "$@" > '${ran}'`);
    // Stands in for the app.
    const app = spawn('sleep', ['30'], { stdio: 'ignore' });
    openOnceQuit(koda, app.pid!, process.env);
    await new Promise((r) => setTimeout(r, 600));
    expect(existsSync(ran)).toBe(false);
    app.kill();
    await until(() => existsSync(ran));
    expect(readFileSync(ran, 'utf8').trim()).toBe('app');
  });
});
