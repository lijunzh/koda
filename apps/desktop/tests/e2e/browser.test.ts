// The Browser pane, as Claude Code's desktop app has one: Shift+Cmd+B, an
// address bar over a page the main process draws, Back and Forward; no
// file: address typed; the page steps aside while a menu is open over it.
// Keep cookies, as Claude's: Per thread survives a restart, and Until quit
// deletes what was saved. Import cookies, as Claude's, from a stand-in
// Chrome profile: cookies and local storage come in, and Manage removes them.
import http from 'node:http';
import type { AddressInfo } from 'node:net';
import { existsSync, mkdirSync, readdirSync, realpathSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { chromeProfile, chromeStorage } from '../browser-fixtures';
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
    const pages: Record<string, string> = {
      '/': '<title>Page one</title><a href="/two">two</a>',
      '/two': '<title>Page two</title><p>two</p>',
      '/busy': '<title>Busy</title><script>let n = 0; setInterval(() => (document.title = `Busy ${++n}`), 50)</script>',
    };
    site = http.createServer((req, res) => {
      res.writeHead(200, { 'content-type': 'text/html' });
      res.end(pages[req.url ?? '/'] ?? '');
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
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New thread' }).click();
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
    // Typing before the bar has the page's address would add to it.
    await expect.poll(() => address.inputValue()).toBe(`http://${base}/`);

    // No file: address from the bar. What is typed there stays while the page
    // goes on changing.
    await address.fill(`${base}/busy`);
    await address.press('Enter');
    await expect.poll(async () => (await views())[0]?.title, { timeout: 15_000 }).toMatch(/^Busy \d/);
    await address.fill('file:///etc/passwd');
    const title = (await views())[0].title;
    await expect.poll(async () => (await views())[0]?.title).not.toBe(title);
    expect(await address.inputValue()).toBe('file:///etc/passwd');
    await address.press('Enter');
    await pane.getByText(/type a web address/).waitFor();
    expect((await views())[0].url).toBe(`http://${base}/busy`);
    // Left without Enter, the bar shows the page's address again.
    await address.fill('half an addr');
    await address.blur();
    expect(await address.inputValue()).toBe(`http://${base}/busy`);

    // A menu over the page: the page steps aside while it is open.
    await page.getByRole('button', { name: 'Browser settings' }).click();
    await expect.poll(async () => (await views())[0]?.visible).toBe(false);
    await page.keyboard.press('Escape');
    await expect.poll(async () => (await views())[0]?.visible).toBe(true);
  });

  // On Linux, whose window is on a display of its own: on a Mac the tests' unseen
  // window never has the keyboard.
  it.skipIf(process.platform === 'darwin')('leaves the keyboard in the address bar while a page loads, and hands it over on Enter and Back', async () => {
    // Each page but the first waits until the test lets it go.
    const held: Array<() => void> = [];
    site = http.createServer((req, res) => {
      const answer = () => {
        res.writeHead(200, { 'content-type': 'text/html' });
        res.end(`<title>${req.url}</title>`);
      };
      if (req.url === '/slow' || req.url === '/first') held.push(answer);
      else answer();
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
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Hi');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });

    // Which has the keyboard, by the main process: the app's page or the Browser's.
    const keyboard = () =>
      app.evaluate(({ BrowserWindow }) => {
        const win = BrowserWindow.getAllWindows()[0];
        const view = win.contentView.children[0] as unknown as { webContents: { isFocused(): boolean } } | undefined;
        return view?.webContents.isFocused() ? 'page' : win.webContents.isFocused() ? 'app' : 'neither';
      });
    // As a click in the app gives it the keyboard.
    const toApp = async () => {
      await app.evaluate(({ BrowserWindow }) => {
        const win = BrowserWindow.getAllWindows()[0];
        win.focus();
        win.webContents.focus();
      });
      await expect.poll(keyboard).toBe('app');
    };
    const title = () =>
      app.evaluate(({ BrowserWindow }) => {
        const view = BrowserWindow.getAllWindows()[0].contentView.children[0] as unknown as { webContents: { getTitle(): string } } | undefined;
        return view?.webContents.getTitle() ?? '';
      });
    await page.keyboard.press('Meta+Shift+b');
    const pane = page.getByTestId('browser-pane');
    const address = pane.getByRole('textbox', { name: 'Address' });
    await pane.getByText('Type a URL to open a site.').waitFor({ timeout: 15_000 });

    // The pane's first page, and one after it: typed on while each loads.
    for (const slow of ['/first', '/slow']) {
      await address.fill(base + slow);
      await address.press('Enter');
      await expect.poll(() => held.length, { timeout: 15_000 }).toBe(1);
      await toApp();
      await address.fill('half an addr');
      held.pop()!();
      await expect.poll(title, { timeout: 15_000 }).toBe(slow);
      expect(await keyboard(), slow).toBe('app');
      expect(await address.inputValue()).toBe('half an addr');
    }

    // Enter hands it to the page, and so does Back.
    await address.fill(`${base}/two`);
    await address.press('Enter');
    await expect.poll(title, { timeout: 15_000 }).toBe('/two');
    await expect.poll(keyboard).toBe('page');
    await toApp();
    await pane.getByRole('button', { name: 'Back' }).click();
    await expect.poll(keyboard).toBe('page');
  });

  it('closes its pages when the app’s page loads again, whose menu has no Reload', async () => {
    site = http.createServer((_req, res) => {
      res.writeHead(200, { 'content-type': 'text/html' });
      res.end('<title>Page one</title>');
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
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New thread' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Hi');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });

    // No Reload or Force Reload anywhere in the menu bar; Edit's Paste is there.
    const roles = await app.evaluate(({ Menu }) => {
      const all: string[] = [];
      const walk = (items: Electron.MenuItem[]) => {
        for (const item of items) {
          if (item.role) all.push(item.role.toLowerCase());
          if (item.submenu) walk(item.submenu.items);
        }
      };
      walk(Menu.getApplicationMenu()?.items ?? []);
      return all;
    });
    expect(roles).not.toContain('reload');
    expect(roles).not.toContain('forcereload');
    expect(roles).toContain('paste');

    const views = () => app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].contentView.children.length);
    await page.keyboard.press('Meta+Shift+b');
    const address = page.getByTestId('browser-pane').getByRole('textbox', { name: 'Address' });
    await address.fill(base);
    await address.press('Enter');
    await expect.poll(views, { timeout: 15_000 }).toBe(1);

    // Loaded again (DevTools can still reload it): the old page's view goes with it.
    await page.reload();
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await expect.poll(views, { timeout: 15_000 }).toBe(0);
  });

  it('keeps a thread’s cookies across a restart, and deletes them for Until quit', async () => {
    site = http.createServer((req, res) => {
      const headers: Record<string, string> = { 'content-type': 'text/html' };
      if (req.url === '/set') headers['set-cookie'] = 'seen=yes; Max-Age=3600; Path=/';
      res.writeHead(200, headers);
      res.end(`<title>${req.url === '/set' ? 'set' : `cookie ${req.headers.cookie ?? 'none'}`}</title>`);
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
    await open.page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await open.app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await open.page.getByRole('button', { name: 'New thread' }).click();
    const prompt = open.page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Cookie work');
    await prompt.press('Enter');
    await open.page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });

    const title = () =>
      open!.app.evaluate(({ BrowserWindow }) => {
        const views = BrowserWindow.getAllWindows()[0].contentView.children;
        return (views[0] as unknown as { webContents?: { getTitle(): string } } | undefined)?.webContents?.getTitle() ?? '';
      });
    const browse = async (to: string) => {
      const address = open!.page.getByTestId('browser-pane').getByRole('textbox', { name: 'Address' });
      await address.fill(to);
      await address.press('Enter');
    };
    const keep = async (choice: string) => {
      await open!.page.getByRole('button', { name: 'Browser settings' }).click();
      await open!.page.getByRole('menuitem', { name: /Keep cookies/ }).click();
      await open!.page.getByRole('menuitemradio', { name: new RegExp(choice) }).click();
    };
    const saved = () => {
      const folder = path.join(home, 'app-data', 'Partitions');
      return existsSync(folder) ? readdirSync(folder).filter((n) => n.startsWith('koda-browser-')) : [];
    };

    // Per thread: the page moves to the thread's saved browser and sets a cookie there.
    await open.page.keyboard.press('Meta+Shift+b');
    await open.page.getByTestId('browser-pane').getByText('Type a URL to open a site.').waitFor({ timeout: 15_000 });
    await keep('Per thread');
    await expect.poll(() => open!.page.getByRole('menu').count()).toBe(0);
    await browse(`${base}/set`);
    await expect.poll(title, { timeout: 15_000 }).toBe('set');
    await expect.poll(saved, { timeout: 15_000 }).toEqual([expect.stringMatching(/^koda-browser-session-/)]);

    // After a restart, the thread's browser still has it.
    await shutDown(open, [home]);
    open = await openApp(home);
    await open.page.getByRole('navigation').getByRole('button', { name: /Cookie work/ }).click({ timeout: 30_000 });
    await open.page.keyboard.press('Meta+Shift+b');
    await open.page.getByTestId('browser-pane').getByText('Type a URL to open a site.').waitFor({ timeout: 15_000 });
    await browse(base);
    await expect.poll(title, { timeout: 15_000 }).toBe('cookie seen=yes');

    // Until quit: the page moves to memory, without the cookie, and the saved browser is deleted.
    await keep('Until quit');
    await expect.poll(title, { timeout: 15_000 }).toBe('cookie none');
    await expect.poll(saved, { timeout: 15_000 }).toEqual([]);
  });
  it('imports a site’s cookies and local storage from Chrome, and removes them', async () => {
    site = http.createServer((req, res) => {
      res.writeHead(200, { 'content-type': 'text/html' });
      res.end(
        req.url === '/storage'
          ? "<title>storage</title><script>document.title = 'storage ' + localStorage.getItem('token')</script>"
          : `<title>cookie ${req.headers.cookie ?? 'none'}</title>`,
      );
    });
    await new Promise<void>((resolve) => site!.listen(0, '127.0.0.1', resolve));
    const port = (site.address() as AddressInfo).port;
    const base = `127.0.0.1:${port}`;

    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(project);
    // A stand-in Chrome, its cookie key from a stand-in Keychain password.
    const support = path.join(home, 'browsers');
    const profile = chromeProfile(support, 'stand-in', [
      { host: '127.0.0.1', name: 'sid', value: 'secret-1', httpOnly: true, expires: Date.now() / 1000 + 86_400 },
      { host: '.other.example', name: 'x', value: 'y', expires: Date.now() / 1000 + 86_400 },
    ]);
    chromeStorage(profile, { [`http://${base}`]: { token: 'abc' } });
    model = await scriptedModel([{ text: 'Hello.' }]);
    useModel(home, model);
    open = await openApp(home, { KODA_TEST_BROWSER_DATA: support, KODA_TEST_SAFE_STORAGE: 'stand-in' });
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    let asked = 0;
    await app.evaluate(({ dialog, systemPreferences }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
      // The agreement Claude asks for: Continue, and no Touch ID here.
      systemPreferences.canPromptTouchID = () => false;
      (globalThis as { asked?: number }).asked = 0;
      dialog.showMessageBox = (async () => {
        (globalThis as { asked?: number }).asked!++;
        return { response: 0, checkboxChecked: false };
      }) as typeof dialog.showMessageBox;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New thread' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Import work');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });

    const title = () =>
      app.evaluate(({ BrowserWindow }) => {
        const views = BrowserWindow.getAllWindows()[0].contentView.children;
        return (views[0] as unknown as { webContents?: { getTitle(): string } } | undefined)?.webContents?.getTitle() ?? '';
      });
    const browse = async (to: string) => {
      const address = page.getByTestId('browser-pane').getByRole('textbox', { name: 'Address' });
      await address.fill(to);
      await address.press('Enter');
    };
    const menu = async (item: string) => {
      await page.getByRole('button', { name: 'Browser settings' }).click();
      await page.getByRole('menuitem', { name: item }).click();
    };

    await page.keyboard.press('Meta+Shift+b');
    await page.getByTestId('browser-pane').getByText('Type a URL to open a site.').waitFor({ timeout: 15_000 });
    await browse(base);
    await expect.poll(title, { timeout: 15_000 }).toBe('cookie none');

    // Choose Chrome's profile, agree, choose the site, import.
    await menu('Import cookies…');
    const dialog = page.getByRole('dialog', { name: 'Import cookies from your browser' });
    await expect.poll(() => dialog.getByRole('combobox', { name: 'Choose a browser' }).inputValue()).toBe('chrome:Default');
    await dialog.getByRole('button', { name: 'Continue' }).click();
    await dialog.getByText('Choose sites to import').waitFor({ timeout: 15_000 });
    asked = await app.evaluate(() => (globalThis as { asked?: number }).asked ?? 0);
    expect(asked).toBe(1);
    const sites = dialog.getByRole('list', { name: 'Sites' });
    await expect.poll(() => sites.getByRole('checkbox').count()).toBe(2);
    await sites.getByRole('checkbox', { name: /127\.0\.0\.1/ }).check();
    await dialog.getByRole('button', { name: 'Import' }).click();
    await dialog.getByText('Imported cookies and site data for 1 site.').waitFor({ timeout: 30_000 });
    await dialog.getByText('Imported cookies will be cleared when you quit Koda.').waitFor();
    await dialog.getByRole('button', { name: 'Done' }).click();

    // The page reloaded signed in; local storage came too; the other site didn't.
    await expect.poll(title, { timeout: 15_000 }).toBe('cookie sid=secret-1');
    await browse(`${base}/storage`);
    await expect.poll(title, { timeout: 15_000 }).toBe('storage abc');
    const other = await app.evaluate(async ({ session }) => (await session.fromPartition('koda-browser').cookies.get({ domain: 'other.example' })).length);
    expect(other).toBe(0);

    // Manage imported cookies removes the site: its cookies and its storage.
    await menu('Manage imported cookies');
    const manage = page.getByRole('dialog', { name: 'Manage imported cookies' });
    await manage.getByRole('button', { name: 'Remove 127.0.0.1' }).click();
    await manage.getByText('No imported sites.').waitFor({ timeout: 15_000 });
    await manage.getByRole('button', { name: 'Done' }).click();
    await expect.poll(title, { timeout: 15_000 }).toBe('storage null');
    await browse(base);
    await expect.poll(title, { timeout: 15_000 }).toBe('cookie none');
  });
});
