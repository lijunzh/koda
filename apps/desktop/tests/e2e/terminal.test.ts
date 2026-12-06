// The Terminal pane, as Claude Code's desktop app has one: Cmd+J opens a
// shell in the session's folder, run by Koda's server in its sandbox
// (Codex's `command/exec`), typed into from the page; one outside the
// sandbox only after the user confirms it in a system dialog. The shell
// outlives a load the window refuses, and closes when the page loads again.
import { mkdirSync, realpathSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
import { type Model, scriptedModel, useModel } from './model';

let open: OpenApp | undefined;
let model: Model | undefined;
const homes: string[] = [];

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
});

describe.skipIf(!koda)('the terminal', () => {
  it('runs a shell in the sandbox, and outside it only once confirmed', async () => {
    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(project);
    model = await scriptedModel([{ text: 'Hello.' }]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New session' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Hi');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });

    // Cmd+J: a shell in the sandbox, which the first line says.
    await page.keyboard.press('Meta+j');
    const pane = page.getByTestId('terminal-pane');
    // What the terminal shows, as its accessibility tree has it (the
    // WebGL renderer draws on a canvas).
    const screen = pane.locator('.xterm-accessibility-tree');
    await expect.poll(() => screen.innerText(), { timeout: 15_000 }).toContain("In Koda's sandbox");
    await pane.locator('.xterm').click();
    await page.keyboard.type('echo made-$((40+2)) > inside.txt; cat inside.txt\n');
    await expect.poll(() => screen.innerText(), { timeout: 15_000 }).toContain('made-42');

    // Outside the sandbox: declined, nothing opens; confirmed, it does.
    const confirms: string[] = [];
    const answer = async (response: number) =>
      app.evaluate(({ dialog }, response) => {
        const g = globalThis as unknown as { asked?: string[] };
        g.asked = [];
        dialog.showMessageBox = (async (_w: unknown, o: { message: string }) => {
          g.asked!.push(o.message);
          return { response, checkboxChecked: false };
        }) as unknown as typeof dialog.showMessageBox;
      }, response);
    await answer(1);
    await page.getByRole('button', { name: 'Terminal settings' }).click();
    await page.getByRole('menuitem', { name: /Open outside the sandbox/ }).click();
    await expect.poll(() => screen.innerText(), { timeout: 15_000 }).toContain('Not opened');
    confirms.push(...(await app.evaluate(() => (globalThis as unknown as { asked: string[] }).asked)));
    await answer(0);
    await page.getByRole('button', { name: 'Terminal settings' }).click();
    await page.getByRole('menuitem', { name: /Open outside the sandbox/ }).click();
    await expect.poll(() => screen.innerText(), { timeout: 15_000 }).toContain("Outside Koda's sandbox");
    confirms.push(...(await app.evaluate(() => (globalThis as unknown as { asked: string[] }).asked)));
    expect(confirms).toEqual(["Open a terminal outside Koda's sandbox?", "Open a terminal outside Koda's sandbox?"]);
  });

  it('keeps its shell through a load the window refuses, and closes it when the page loads again', async () => {
    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(project);
    model = await scriptedModel([{ text: 'Hello.' }]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New session' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Hi');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });

    await page.keyboard.press('Meta+j');
    const pane = page.getByTestId('terminal-pane');
    const screen = pane.locator('.xterm-accessibility-tree');
    await expect.poll(() => screen.innerText(), { timeout: 15_000 }).toContain("In Koda's sandbox");
    await pane.locator('.xterm').click();
    await page.keyboard.type('echo shell-$$\n');
    const pid = async () => (await screen.innerText()).match(/^shell-(\d+)$/m)?.[1];
    await expect.poll(pid, { timeout: 15_000 }).toMatch(/^\d+$/);
    const before = await pid();

    // The shells the main process closes, as it asks the server.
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
    const terminated = () => app.evaluate(() => (globalThis as unknown as { terminated: unknown[] }).terminated.length);

    // A load of a web address in the app's window, as a dropped link would
    // start: Electron says it started before `will-navigate` refuses it.
    // The page stays, and so does its shell.
    await page.evaluate(() => {
      location.href = 'http://127.0.0.1:9/';
    });
    await page.waitForTimeout(1_500);
    expect(await terminated()).toBe(0);
    // Playwright waits on its locators for that load to end, which it never
    // does; the page is read from the main process instead. The terminal
    // still has the keyboard.
    const shown = () =>
      app.evaluate(({ BrowserWindow }) =>
        BrowserWindow.getAllWindows()[0].webContents.executeJavaScript(
          "document.querySelector('[data-testid=terminal-pane] .xterm-accessibility-tree')?.innerText ?? ''",
        ),
      ) as Promise<string>;
    await page.keyboard.type('clear; echo shell-$$\n');
    await expect.poll(async () => (await shown()).match(/^shell-(\d+)$/m)?.[1], { timeout: 15_000 }).toBe(before);
    expect(await shown()).not.toContain('The shell ended');

    // Loaded again (DevTools can still reload it): the old page's shell is closed.
    await page.reload();
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await expect.poll(terminated, { timeout: 15_000 }).toBe(1);
  });
});
