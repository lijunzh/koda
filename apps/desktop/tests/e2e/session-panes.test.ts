// Each session's side panel is its own, as Claude Code's panes are ("The
// terminal opens in your session's working directory"): switching to
// another session and back finds the same Terminal shell, with what it
// printed, and the same Browser page, hidden meanwhile, never drawn over the
// other session. A popped-out Terminal's window stays open through the
// switch; Changes docks back. Archiving or deleting a session closes its
// shell and its page.
import { mkdirSync, realpathSync } from 'node:fs';
import http from 'node:http';
import type { AddressInfo } from 'node:net';
import path from 'node:path';
import type { ElectronApplication, Page } from 'playwright-core';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
import { type Model, scriptedModel, useModel } from './model';

let open: OpenApp | undefined;
let model: Model | undefined;
let site: http.Server | undefined;
const homes: string[] = [];

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
  site?.close();
  site = undefined;
});

/** What a terminal shows, from its accessibility tree (WebGL draws on a canvas). */
const screenOf = (page: Page) => page.locator('[data-testid=terminal-pane] .xterm-accessibility-tree').first();
/** The shell's process id, as `echo shell-$$` printed it last. */
const pidOf = async (page: Page) => [...(await screenOf(page).innerText()).matchAll(/^shell-(\d+)$/gm)].at(-1)?.[1];

/** Whether process `pid` is still running. */
function alive(pid: string): boolean {
  try {
    process.kill(Number(pid), 0);
    return true;
  } catch {
    return false;
  }
}

/** Each Browser view's visibility, in the app's window. */
const views = (app: ElectronApplication) =>
  app.evaluate(({ BrowserWindow }) =>
    BrowserWindow.getAllWindows()
      .find((w) => w.webContents.getURL().startsWith('app://'))!
      .contentView.children.map((v) => (v as unknown as { getVisible(): boolean }).getVisible()),
  );

/** Count the shells the main process closes, as it asks the server. */
async function countTerminations(app: ElectronApplication): Promise<() => Promise<number>> {
  await app.evaluate(() => {
    const g = globalThis as unknown as {
      kodaTestConnection: { request(method: string, params: unknown): Promise<unknown> };
      terminated: unknown[];
    };
    g.terminated = [];
    const real = g.kodaTestConnection.request.bind(g.kodaTestConnection);
    g.kodaTestConnection.request = (method, params) => {
      if (method === 'command/exec/terminate') g.terminated.push(params);
      return real(method, params);
    };
  });
  return () => app.evaluate(() => (globalThis as unknown as { terminated: unknown[] }).terminated.length);
}

/** An app with a project folder, a site to browse, and the model's answers. */
async function start(answers: string[]) {
  site = http.createServer((_req, res) => {
    res.writeHead(200, { 'content-type': 'text/html' });
    res.end('<title>Page one</title><p>one</p>');
  });
  await new Promise<void>((resolve) => site!.listen(0, '127.0.0.1', resolve));
  const base = `127.0.0.1:${(site.address() as AddressInfo).port}`;
  const home = scratch();
  homes.push(home);
  mkdirSync(path.join(home, 'project'));
  const project = realpathSync(path.join(home, 'project'));
  model = await scriptedModel(answers.map((text) => ({ text })));
  useModel(home, model);
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, project);
  const ask = async (prompt: string, answer: string) => {
    await page.getByRole('button', { name: 'New session' }).click();
    await expect.poll(() => page.getByTestId('agent-message').count()).toBe(0);
    const box = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await box.fill(prompt);
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: answer }).waitFor({ timeout: 30_000 });
  };
  /** Cmd+J, and the shell's process id once it says it. */
  const shell = async () => {
    await page.keyboard.press('Meta+j');
    await expect.poll(() => screenOf(page).innerText(), { timeout: 15_000 }).toContain("In Koda's sandbox");
    await page.getByTestId('terminal-pane').locator('.xterm').click();
    await page.keyboard.type('echo shell-$$\n');
    await expect.poll(() => pidOf(page), { timeout: 15_000 }).toMatch(/^\d+$/);
    return (await pidOf(page))!;
  };
  /** Shift+Cmd+B, and the site in it. */
  const browse = async () => {
    await page.keyboard.press('Meta+Shift+b');
    const address = page.getByTestId('browser-pane').getByRole('textbox', { name: 'Address' });
    await address.fill(base);
    await address.press('Enter');
    await expect.poll(() => views(app), { timeout: 15_000 }).toEqual([true]);
  };
  return { app, page, ask, shell, browse, list: page.getByRole('navigation') };
}

describe.skipIf(!koda)('each session’s panes', () => {
  it('keeps a session’s shell and page while another session is shown, and gives them back', async () => {
    const { app, page, ask, shell, browse, list } = await start(['First answer.', 'Second answer.']);
    await ask('Alpha question', 'First answer.');
    const alpha = await shell();
    await page.keyboard.type('echo printed-before-$((40+2))\n');
    await expect.poll(() => screenOf(page).innerText(), { timeout: 15_000 }).toContain('printed-before-42');
    await browse();
    const terminated = await countTerminations(app);

    // Another session, past the second the Terminal used to wait for its
    // pane before closing its shell: Alpha's page is kept, hidden, not drawn
    // over Beta; its shell runs on.
    await ask('Beta question', 'Second answer.');
    expect(await page.getByTestId('side-panel').count()).toBe(0);
    await expect.poll(() => views(app)).toEqual([false]);
    await page.waitForTimeout(2_000);
    expect(await views(app)).toEqual([false]);
    expect(await terminated()).toBe(0);
    expect(alive(alpha)).toBe(true);
    // Beta's Terminal is its own shell.
    const beta = await shell();
    expect(beta).not.toBe(alpha);
    expect(await screenOf(page).innerText()).not.toContain('printed-before-42');

    // Back to Alpha: its panel as it was left, the Browser in front with
    // its page shown again, and the same shell with what it printed.
    await list.getByRole('button', { name: /Alpha question/ }).click();
    const side = page.getByTestId('side-panel');
    await side.getByRole('tab', { name: 'Browser', selected: true }).waitFor({ timeout: 10_000 });
    expect(await side.getByRole('tab').allInnerTexts()).toEqual(['Terminal', 'Browser']);
    await expect.poll(() => views(app)).toEqual([true]);
    const port = (site!.address() as AddressInfo).port;
    expect(await page.getByTestId('browser-pane').getByRole('textbox', { name: 'Address' }).inputValue()).toBe(`http://127.0.0.1:${port}/`);
    await side.getByRole('tab', { name: 'Terminal' }).click();
    await expect.poll(() => views(app)).toEqual([false]);
    await expect.poll(() => screenOf(page).innerText(), { timeout: 10_000 }).toContain('printed-before-42');
    await page.getByTestId('terminal-pane').locator('.xterm').click();
    await page.keyboard.type('clear; echo shell-$$\n');
    await expect.poll(() => pidOf(page), { timeout: 15_000 }).toBe(alpha);
    expect(await terminated()).toBe(0);
    expect(alive(beta)).toBe(true);

    // Closing its tab closes it.
    await side.getByRole('button', { name: 'Close Terminal' }).click();
    await expect.poll(terminated, { timeout: 15_000 }).toBe(1);
    await expect.poll(() => alive(alpha), { timeout: 15_000 }).toBe(false);
  });

  it('closes a session’s shell and page when it is archived or deleted', async () => {
    const { app, page, ask, shell, browse, list } = await start(['First answer.', 'Second answer.']);
    await ask('Alpha question', 'First answer.');
    const alpha = await shell();
    await browse();
    await ask('Beta question', 'Second answer.');
    const beta = await shell();
    const terminated = await countTerminations(app);
    await page.waitForTimeout(1_500);
    expect(await terminated()).toBe(0);
    expect(await views(app)).toEqual([false]);

    // Alpha, not on screen, archived from its row: its shell and page go.
    const row = list.getByTestId('folder-group').getByRole('listitem').filter({ hasText: 'Alpha question' });
    await row.hover();
    await row.getByRole('button', { name: 'Session actions' }).click();
    await page.getByRole('menuitem', { name: 'Archive' }).click();
    await expect.poll(terminated, { timeout: 30_000 }).toBe(1);
    await expect.poll(() => views(app)).toEqual([]);
    await expect.poll(() => alive(alpha), { timeout: 15_000 }).toBe(false);
    expect(alive(beta)).toBe(true);

    // Beta, on screen, deleted: its shell goes too.
    await app.evaluate(({ dialog }) => {
      dialog.showMessageBox = (async () => ({ response: 0, checkboxChecked: false })) as unknown as typeof dialog.showMessageBox;
    });
    await page.getByRole('button', { name: 'Session menu' }).click();
    await page.getByRole('menuitem', { name: 'Delete' }).click();
    await page.getByTestId('new-session').waitFor({ timeout: 30_000 });
    await expect.poll(terminated, { timeout: 30_000 }).toBe(2);
    await expect.poll(() => alive(beta), { timeout: 15_000 }).toBe(false);
  });

  it('keeps a popped-out Terminal open while another session is shown, and docks Changes back', async () => {
    const { app, page, ask, shell, list } = await start(['First answer.', 'Second answer.']);
    await ask('Alpha question', 'First answer.');
    const alpha = await shell();
    const side = page.getByTestId('side-panel');
    const opened = app.waitForEvent('window');
    await side.getByRole('button', { name: 'Pop out Terminal' }).click();
    const terminal = await opened;
    await terminal.getByTestId('popped-out-pane').waitFor({ timeout: 10_000 });
    await page.keyboard.press('Meta+Shift+d');
    await side.getByRole('tab', { name: 'Changes', selected: true }).waitFor();
    const second = app.waitForEvent('window');
    await side.getByRole('button', { name: 'Pop out Changes' }).click();
    const changes = await second;
    await changes.getByTestId('popped-out-pane').waitFor({ timeout: 10_000 });

    // Beta shown: the Terminal's window stays, its shell answering there;
    // Changes, drawn from Alpha's conversation, closes its window.
    await ask('Beta question', 'Second answer.');
    await expect.poll(() => changes.isClosed()).toBe(true);
    expect(terminal.isClosed()).toBe(false);
    await terminal.locator('.xterm').click();
    await terminal.keyboard.type('clear; echo shell-$$\n');
    await expect.poll(() => pidOf(terminal), { timeout: 15_000 }).toBe(alpha);

    // Back to Alpha: Changes is a tab again; the Terminal is still popped
    // out, and Dock brings the same shell into the panel.
    await list.getByRole('button', { name: /Alpha question/ }).click();
    await side.getByRole('tab', { name: 'Changes' }).waitFor({ timeout: 10_000 });
    expect(await side.getByRole('tab', { name: 'Terminal' }).count()).toBe(0);
    await terminal.getByRole('button', { name: 'Dock Terminal' }).click();
    await expect.poll(() => terminal.isClosed()).toBe(true);
    await side.getByRole('tab', { name: 'Terminal', selected: true }).waitFor();
    await page.getByTestId('terminal-pane').locator('.xterm').click();
    await page.keyboard.type('clear; echo shell-$$\n');
    await expect.poll(() => pidOf(page), { timeout: 15_000 }).toBe(alpha);
  });
});
