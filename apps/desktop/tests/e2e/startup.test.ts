// The app starts Koda's server, or joins it, and follows the version rule,
// driven as a user would, against a real `koda serve`.
import { chmodSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { KodaClient } from '../../src/main/koda-client';
import { scratch, script } from '../helpers';
import { type OpenApp, koda, openApp, socketOf, shutDown, stopServer } from './app';

const appVersion = (JSON.parse(readFileSync(path.join(__dirname, '../../package.json'), 'utf8')) as { version: string })
  .version;

let open: OpenApp | undefined;
const homes: string[] = [];

afterEach(async () => {
  // The server first: on Linux, a server the app started holds one of the
  // app's output pipes, and Playwright counts the app closed only once they
  // all are (the app itself has quit by then).
  await shutDown(open, homes.splice(0));
  open = undefined;
});

function home(): string {
  const folder = scratch();
  homes.push(folder);
  return folder;
}

/**
 * A server of an older Koda on `socket`, with a turn running in one session:
 * asked only if idle, it says so; told to stop, it stops.
 */
function olderServer(socket: string): Promise<net.Server> {
  mkdirSync(path.dirname(socket), { recursive: true });
  chmodSync(path.dirname(socket), 0o700);
  const server = net.createServer((connection) => {
    let buffer = '';
    connection.setEncoding('utf8');
    connection.on('data', (chunk: string) => {
      buffer += chunk;
      let end;
      while ((end = buffer.indexOf('\n')) >= 0) {
        const request = JSON.parse(buffer.slice(0, end));
        buffer = buffer.slice(end + 1);
        const answer = (result: object) =>
          connection.write(JSON.stringify({ jsonrpc: '2.0', id: request.id, result }) + '\n');
        if (request.method === 'initialize') {
          answer({ serverInfo: { name: 'koda', version: '0.0.1' } });
        } else if (request.method === 'serve/stop' && request.params?.ifIdle) {
          answer({ stopped: false, working: 1, reason: '1 session(s) working' });
        } else if (request.method === 'serve/stop') {
          answer({ stopped: true, working: 1 });
          server.close();
          rmSync(socket, { force: true });
        }
      }
    });
  });
  return new Promise((resolve) => server.listen(socket, () => resolve(server)));
}

interface TestUpdates {
  deps: { find(): string };
  check(force: boolean): Promise<unknown>;
}

describe.skipIf(!koda)('the app and the server', () => {
  it('starts the server, and starts it again when it goes away', async () => {
    const h = home();
    open = await openApp(h);
    const connected = open.page.getByTestId('connected');
    await connected.waitFor({ timeout: 30_000 });
    expect(await connected.textContent()).toContain(`Connected to Koda ${appVersion}`);
    expect(existsSync(socketOf(h))).toBe(true);

    // What the connection goes through, kept in the main process, so nothing
    // is missed between two looks at the window.
    await open.app.evaluate(() => {
      const g = globalThis as unknown as {
        states: string[];
        kodaTestConnection: { on(event: string, f: (status: { state: string }) => void): void };
      };
      g.states = [];
      g.kodaTestConnection.on('status', (status) => g.states.push(status.state));
    });
    // `koda serve --stop`, with the window open: the app starts a server at the
    // same socket at once, and the command is done when the one it stopped has
    // gone (it throws if the command fails).
    stopServer(h);
    // The window reconnects, starting a server again, as the TUI does: it has
    // lost the server, then connected to one.
    await expect
      .poll(() => open!.app.evaluate(() => (globalThis as unknown as { states: string[] }).states.join(' ')), { timeout: 30_000 })
      .toMatch(/reconnecting.* connected$/);
    await connected.waitFor({ timeout: 30_000 });
    expect(existsSync(socketOf(h))).toBe(true);
  });

  it("asks about an older server's running turns, and replaces it when told to", async () => {
    const h = home();
    const older = await olderServer(socketOf(h));
    open = await openApp(h);
    const busy = open.page.getByTestId('busy');
    await busy.waitFor({ timeout: 30_000 });
    expect(await busy.textContent()).toContain('turn running in 1 session');
    await open.page.getByRole('button', { name: /Restart it now/ }).click();
    await open.page.getByTestId('connected').waitFor({ timeout: 30_000 });
    expect(older.listening).toBe(false);
  });

  it("says Koda was updated when a newer Koda replaces its server, and doesn't start its own", async () => {
    const h = home();
    open = await openApp(h);
    await open.page.getByTestId('connected').waitFor({ timeout: 30_000 });

    // A newer Koda asks the server to make way, as after `brew upgrade`.
    const newer = new KodaClient();
    await newer.connect(socketOf(h));
    await newer.request('initialize', { clientInfo: { name: 'newer-koda', version: '99.0.0' } });
    await newer.request('serve/stop', { ifIdle: true, forUpdate: '99.0.0' });
    newer.close();

    const updated = open.page.getByTestId('updated');
    await updated.waitFor({ timeout: 30_000 });
    expect(await updated.textContent()).toContain('Koda was updated to 99.0.0');
    expect(await open.page.getByRole('button', { name: 'Restart now' }).isVisible()).toBe(true);
    // The server answers `serve/stop` before it stops: its socket goes when it has.
    await expect.poll(() => existsSync(socketOf(h)), { timeout: 30_000 }).toBe(false);
    // The old window doesn't bring back a server of its own version.
    await new Promise((r) => setTimeout(r, 3000));
    expect(existsSync(socketOf(h))).toBe(false);
  });

  it('offers to restart when a newer Koda is installed, and opens it with koda app once quit', async () => {
    const h = home();
    open = await openApp(h);
    await open.page.getByTestId('connected').waitFor({ timeout: 30_000 });

    // `brew upgrade koda`: the koda on PATH is newer than the app.
    const bin = scratch();
    const ran = path.join(bin, 'ran');
    const version = path.join(bin, 'version');
    writeFileSync(version, 'koda 99.0.0\n');
    const newer = script(bin, 'koda', `case "$1" in --version) cat '${version}';; app) echo app > '${ran}';; esac`);
    const look = () =>
      open!.app.evaluate((_electron, newer) => {
        const updates = (globalThis as unknown as { kodaTestUpdates: TestUpdates }).kodaTestUpdates;
        updates.deps.find = () => newer;
        return updates.check(true).then(() => undefined);
      }, newer);
    await look();

    const banner = open.page.getByTestId('update');
    await banner.waitFor({ timeout: 10_000 });
    expect(await banner.textContent()).toContain(`Koda 99.0.0 is installed; this window is ${appVersion}.`);
    // The window still works: the session list is there.
    expect(await open.page.getByRole('button', { name: /New session/ }).first().isVisible()).toBe(true);

    // Later puts it away until a newer one still is installed.
    await open.page.getByRole('button', { name: 'Later' }).click();
    await expect.poll(() => banner.isVisible()).toBe(false);
    await look();
    expect(await banner.isVisible()).toBe(false);
    writeFileSync(version, 'koda 99.0.1\n');
    await look();
    await banner.waitFor({ timeout: 10_000 });
    expect(await banner.textContent()).toContain('Koda 99.0.1 is installed');

    // Restart now quits, then the newer koda opens its app.
    // The app's process, not Playwright's close: on Linux that waits for the
    // server the app started, which holds one of the app's output pipes.
    const app = open.app.process();
    const quit = new Promise((resolve) => (app.exitCode !== null ? resolve(null) : app.once('exit', resolve)));
    await open.page.getByRole('button', { name: 'Restart now' }).click();
    await quit;
    open = undefined;
    await expect.poll(() => existsSync(ran), { timeout: 15_000 }).toBe(true);
    expect(readFileSync(ran, 'utf8').trim()).toBe('app');
  });
});
