// The Browser pane, as Claude Code's desktop app has one: Shift+Cmd+B, an
// address bar over a page the main process draws, Back and Forward; no
// file: address typed; the page steps aside while a menu is open over it.
import http from 'node:http';
import type { AddressInfo } from 'node:net';
import { mkdirSync, realpathSync } from 'node:fs';
import path from 'node:path';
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

/** The browser views' titles, URLs and visibility, from the main process. */
type Views = Array<{ title: string; url: string; visible: boolean }>;

describe.skipIf(!koda)('the browser pane', () => {
  it('browses, goes back, refuses a file address, and steps aside for a menu', async () => {
    site = http.createServer((req, res) => {
      res.writeHead(200, { 'content-type': 'text/html' });
      res.end(req.url === '/two' ? '<title>Page two</title><p>two</p>' : '<title>Page one</title><a href="/two">two</a>');
    });
    await new Promise<void>((resolve) => site!.listen(0, '127.0.0.1', resolve));
    const base = `127.0.0.1:${(site.address() as AddressInfo).port}`;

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

    const views = () =>
      app.evaluate(({ BrowserWindow }) =>
        BrowserWindow.getAllWindows()[0].contentView.children.map((v) => {
          const c = (v as unknown as { webContents: { getTitle(): string; getURL(): string } }).webContents;
          return { title: c.getTitle(), url: c.getURL(), visible: (v as unknown as { getVisible(): boolean }).getVisible() };
        }),
      ) as Promise<Views>;

    await page.keyboard.press('Meta+Shift+b');
    const pane = page.getByTestId('browser-pane');
    await pane.getByText('Type a URL to open a site.').waitFor({ timeout: 15_000 });
    const address = pane.getByRole('textbox', { name: 'Address' });
    await address.fill(base);
    await address.press('Enter');
    await expect.poll(async () => (await views())[0]?.title, { timeout: 15_000 }).toBe('Page one');
    await expect.poll(async () => (await views())[0]?.visible).toBe(true);
    await expect.poll(() => address.inputValue()).toBe(`http://${base}/`);

    await address.fill(`${base}/two`);
    await address.press('Enter');
    await expect.poll(async () => (await views())[0]?.title, { timeout: 15_000 }).toBe('Page two');
    await pane.getByRole('button', { name: 'Back' }).click();
    await expect.poll(async () => (await views())[0]?.title, { timeout: 15_000 }).toBe('Page one');

    // No file: address from the bar.
    await address.fill('file:///etc/passwd');
    await address.press('Enter');
    await pane.getByText(/type a web address/).waitFor();
    expect((await views())[0].url).toBe(`http://${base}/`);

    // A menu over the page: the page steps aside while it is open.
    await page.getByRole('button', { name: 'Browser settings' }).click();
    await expect.poll(async () => (await views())[0]?.visible).toBe(false);
    await page.keyboard.press('Escape');
    await expect.poll(async () => (await views())[0]?.visible).toBe(true);
  });
});
