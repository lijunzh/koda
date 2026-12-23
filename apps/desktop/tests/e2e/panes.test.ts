// Arranging the side panel's panes, as Claude Code's desktop app does: drag
// a tab to move it, drag the panel's edge to resize it (kept for the next
// run), and Minimize the Terminal to a corner of the conversation, which a
// drag of its header moves to another corner and Expand brings back.
// Hiding the panel keeps its panes, the Terminal's shell and the Browser's
// page among them, out of sight until it shows again.
import { mkdirSync, realpathSync } from 'node:fs';
import http from 'node:http';
import type { AddressInfo } from 'node:net';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
import { type Model, scriptedModel, useModel } from './model';
import { SAY_SHELL, shellIn } from './shell';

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

describe.skipIf(!koda)('arranging panes', () => {
  it('moves, resizes, minimizes and brings back panes', async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    const project = realpathSync(path.join(home, 'project'));
    model = await scriptedModel([{ text: 'Hello.' }]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, project);
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await box.fill('Hi');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });

    // Terminal, then Changes.
    await page.keyboard.press('Meta+j');
    await page.getByTestId('terminal-pane').waitFor({ timeout: 15_000 });
    await page.keyboard.press('Meta+Shift+d');
    const side = page.getByTestId('side-panel');
    const tabNames = () => side.getByRole('tab').allTextContents();
    await expect.poll(tabNames).toEqual(['Terminal', 'Changes']);

    // Drag Changes onto Terminal: it goes first.
    await side.locator('.side-tab[data-pane="changes"]').dragTo(side.locator('.side-tab[data-pane="terminal"]'));
    await expect.poll(tabNames).toEqual(['Changes', 'Terminal']);

    // Drag the panel's edge 120 px left: it is 120 px wider, and stays so.
    const before = (await side.boundingBox())!.width;
    const edge = (await side.getByRole('separator', { name: 'Resize side panel' }).boundingBox())!;
    await page.mouse.move(edge.x + edge.width / 2, edge.y + 200);
    await page.mouse.down();
    await page.mouse.move(edge.x + edge.width / 2 - 60, edge.y + 200, { steps: 4 });
    await page.mouse.move(edge.x + edge.width / 2 - 120, edge.y + 200, { steps: 4 });
    await page.mouse.up();
    const after = (await side.boundingBox())!.width;
    expect(Math.abs(after - before - 120)).toBeLessThan(4);
    const kept = Number(await page.evaluate(() => localStorage.getItem('koda.sidePanelWidth')));
    expect(Math.abs(kept - after)).toBeLessThanOrEqual(1);

    // Minimize the Terminal: out of the tab row, small in the conversation's bottom right.
    await side.getByRole('tab', { name: 'Terminal' }).click();
    await side.getByRole('button', { name: 'Minimize Terminal' }).click();
    const mini = page.getByTestId('minimized-pane');
    await mini.waitFor();
    await expect.poll(tabNames).toEqual(['Changes']);
    expect(await mini.getAttribute('class')).toContain('corner-bottom-right');
    // Still the same shell: nothing was started again.
    expect(await mini.getByTestId('terminal-pane').count()).toBe(1);
    const chat = (await page.locator('.transcript-area').boundingBox())!;
    const at = (await mini.boundingBox())!;
    expect(at.x + at.width).toBeGreaterThan(chat.x + chat.width - 20);
    expect(at.x + at.width).toBeLessThanOrEqual(chat.x + chat.width);

    // Its header dragged to the top left: it sits there.
    const head = (await mini.locator('.minimized-head').boundingBox())!;
    await page.mouse.move(head.x + 40, head.y + head.height / 2);
    await page.mouse.down();
    await page.mouse.move(chat.x + 60, chat.y + 30, { steps: 6 });
    await page.mouse.up();
    await expect.poll(() => mini.getAttribute('class')).toContain('corner-top-left');
    const moved = (await mini.boundingBox())!;
    expect(moved.x - chat.x).toBeLessThan(20);
    expect(moved.y - chat.y).toBeLessThan(20);

    // Hiding the panel keeps it.
    await side.getByRole('button', { name: 'Hide side panel' }).click();
    await page.waitForTimeout(300);
    expect(await mini.isVisible()).toBe(true);

    // Expand brings it back to the panel, in front.
    await mini.getByRole('button', { name: 'Expand Terminal' }).click();
    await expect.poll(() => mini.count()).toBe(0);
    await expect.poll(tabNames).toEqual(['Changes', 'Terminal']);
    expect(await side.getByRole('tab', { name: 'Terminal' }).getAttribute('aria-selected')).toBe('true');
  });

  it('keeps the Terminal’s shell and the Browser’s page while the panel is hidden', async () => {
    site = http.createServer((_req, res) => {
      res.writeHead(200, { 'content-type': 'text/html' });
      res.end('<title>Page one</title>');
    });
    await new Promise<void>((resolve) => site!.listen(0, '127.0.0.1', resolve));
    const base = `127.0.0.1:${(site.address() as AddressInfo).port}`;
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    const project = realpathSync(path.join(home, 'project'));
    model = await scriptedModel([{ text: 'Hello.' }]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, project);
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await box.fill('Hi');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });

    // A shell that says which it is, then a page in the Browser, in front.
    const views = () =>
      app.evaluate(({ BrowserWindow }) =>
        BrowserWindow.getAllWindows()[0].contentView.children.map((v) => (v as unknown as { getVisible(): boolean }).getVisible()),
      );
    await page.keyboard.press('Meta+j');
    const terminal = page.getByTestId('terminal-pane');
    const screen = terminal.locator('.xterm-accessibility-tree');
    await expect.poll(() => screen.innerText(), { timeout: 15_000 }).toContain("In Koda's sandbox");
    await terminal.locator('.xterm').click();
    await page.keyboard.type(SAY_SHELL);
    const shell = async () => shellIn(await screen.innerText());
    await expect.poll(shell, { timeout: 15_000 }).toBeDefined();
    const before = await shell();
    await page.keyboard.press('Meta+Shift+b');
    const address = page.getByTestId('browser-pane').getByRole('textbox', { name: 'Address' });
    await address.fill(base);
    await address.press('Enter');
    await expect.poll(views, { timeout: 15_000 }).toEqual([true]);

    // Hidden for a while (two seconds): the Browser's page is
    // out of sight over the conversation, not closed.
    const side = page.getByTestId('side-panel');
    await side.getByRole('button', { name: 'Hide side panel' }).click();
    await expect.poll(() => side.isVisible()).toBe(false);
    await expect.poll(views).toEqual([false]);
    await page.waitForTimeout(2_000);
    expect(await views()).toEqual([false]);

    // Shown again: the page back where it was, and the same shell, with
    // what it printed.
    await page.getByRole('button', { name: 'Side panel', exact: true }).click();
    await expect.poll(views).toEqual([true]);
    await side.getByRole('tab', { name: 'Terminal' }).click();
    expect(await screen.innerText()).toContain(`shell-${before}`);
    await terminal.locator('.xterm').click();
    await page.keyboard.type(`clear; ${SAY_SHELL}`);
    await expect.poll(shell, { timeout: 15_000 }).toBe(before);
  });
});
