// The thread list, driven as a user would against a real `koda serve`:
// threads another client makes appear live, grouped by folder; opening one
// shows where it works; a new one starts in the folder picked; deleting asks
// first. The system dialogs are answered from the test, in the main process.
import { mkdirSync, realpathSync } from 'node:fs';
import path from 'node:path';
import type { Page } from 'playwright-core';
import { afterEach, describe, expect, it } from 'vitest';
import { KodaClient } from '../../src/main/koda-client';
import { scratch } from '../helpers';
import { holdRequests, koda, type OpenApp, openApp, socketOf, shutDown } from './app';
import { type Model, scriptedModel, useModel } from './model';

/** The open thread's folder: the first line of its title's tooltip. */
const folderShown = async (page: Page) =>
  (await page.getByRole('heading', { level: 1 }).getAttribute('title'))?.split('\n')[0] ?? null;

let open: OpenApp | undefined;
let client: KodaClient | undefined;
let model: Model | undefined;
const homes: string[] = [];

afterEach(async () => {
  client?.close();
  client = undefined;
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
});

/** A folder under `home`, by its real path (macOS's /var is /private/var). */
function folder(home: string, name: string): string {
  const dir = path.join(home, name);
  mkdirSync(dir, { recursive: true });
  return realpathSync(dir);
}

describe.skipIf(!koda)('the thread list', () => {
  it('shows every folder’s threads live, opens, starts and deletes them', async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await page.getByText('No threads yet.').waitFor();

    // Another client (a TUI, say) starts two threads in two folders.
    client = new KodaClient();
    await client.connect(socketOf(home));
    await client.request('initialize', { clientInfo: { name: 'other-client', version: '0' } });
    const alpha = folder(home, 'alpha');
    const beta = folder(home, 'beta');
    const a = (await client.request<{ thread: { id: string } }>('thread/start', { cwd: alpha })).thread.id;
    await client.request('thread/name/set', { threadId: a, name: 'Alpha work' });
    const b = (await client.request<{ thread: { id: string } }>('thread/start', { cwd: beta })).thread.id;
    await client.request('thread/name/set', { threadId: b, name: 'Beta work' });

    await page.getByRole('button', { name: /Beta work/ }).waitFor();
    await page.getByRole('button', { name: /Alpha work/ }).waitFor();
    const headings = await page.getByTestId('folder-group').locator('h2').allTextContents();
    expect(headings.sort()).toEqual(['alpha', 'beta']);

    // Opening one joins it and shows where it works.
    await page.getByRole('button', { name: /Alpha work/ }).click();
    await expect.poll(() => folderShown(page)).toBe(alpha);
    expect(await page.getByRole('heading', { level: 1 }).textContent()).toBe('Alpha work');

    // A new thread, in the folder the user picks.
    const gamma = folder(home, 'gamma');
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, gamma);
    // The new thread offers the folder worked in last; "Open folder…" asks for another.
    await page.getByRole('button', { name: 'New thread' }).click();
    await page.getByTestId('new-thread').waitFor();
    expect(['alpha', 'beta']).toContain(await page.getByTestId('new-thread-folder').textContent());
    await page.getByRole('button', { name: 'Folder' }).click();
    await page.getByRole('menuitem', { name: 'Open folder…' }).click();
    await expect.poll(() => page.getByTestId('new-thread-folder').textContent()).toBe('gamma');
    // It starts with its first prompt, in that folder.
    expect(await page.getByRole('navigation').getByRole('button', { name: /Gamma work/ }).count()).toBe(0);
    const prompt = page.getByRole('textbox', { name: 'Prompt' });
    await prompt.fill('Gamma work');
    await prompt.press('Enter');
    await expect.poll(() => folderShown(page), { timeout: 30_000 }).toBe(gamma);
    await page.getByTestId('agent-message').filter({ hasText: 'All done.' }).waitFor({ timeout: 30_000 });
    await expect.poll(async () => (await page.getByTestId('folder-group').locator('h2').allTextContents()).sort()).toEqual([
      'alpha',
      'beta',
      'gamma',
    ]);

    // Deleting asks first; "Cancel" keeps it, "Delete" removes it everywhere.
    await page.getByRole('button', { name: /Beta work/ }).click();
    await expect.poll(() => folderShown(page)).toBe(beta);
    const answer = async (response: number) =>
      app.evaluate(({ dialog }, r) => {
        const g = globalThis as { deleteDialogs?: number };
        dialog.showMessageBox = (async () => {
          g.deleteDialogs = (g.deleteDialogs ?? 0) + 1;
          return { response: r, checkboxChecked: false };
        }) as typeof dialog.showMessageBox;
      }, response);
    const asked = () => app.evaluate(() => (globalThis as { deleteDialogs?: number }).deleteDialogs ?? 0);
    await answer(1);
    await page.getByRole('button', { name: 'Thread menu' }).click();
    await page.getByRole('menuitem', { name: 'Delete' }).click();
    // The dialog has been shown and answered "Cancel": only then does the wait
    // below say anything, and only then may the next answer replace this one.
    await expect.poll(asked, { timeout: 30_000 }).toBe(1);
    await new Promise((r) => setTimeout(r, 500));
    expect(await page.getByRole('button', { name: /Beta work/ }).count()).toBe(1);
    await answer(0);
    await page.getByRole('button', { name: 'Thread menu' }).click();
    await page.getByRole('menuitem', { name: 'Delete' }).click();
    // Gone once the server has deleted it and said so: two requests, the dialog and a broadcast away.
    await expect.poll(() => page.getByRole('button', { name: /Beta work/ }).count(), { timeout: 30_000 }).toBe(0);
    // The pane it was in goes back to a new thread.
    await page.getByTestId('new-thread').waitFor();
    const list = await client.request<{ data: Array<{ id: string }> }>('thread/list', {});
    expect(list.data.map((s) => s.id)).not.toContain(b);
  });

  it('says why a thread could not be renamed or deleted, in the list and above the thread', async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    client = new KodaClient();
    await client.connect(socketOf(home));
    await client.request('initialize', { clientInfo: { name: 'other-client', version: '0' } });
    const { thread } = await client.request<{ thread: { id: string } }>('thread/start', { cwd: folder(home, 'alpha') });
    await client.request('thread/name/set', { threadId: thread.id, name: 'Alpha work' });
    await app.evaluate(({ dialog }) => {
      dialog.showMessageBox = (async () => ({ response: 0, checkboxChecked: false })) as typeof dialog.showMessageBox;
    });

    const list = page.getByRole('navigation');
    const row = list.getByRole('listitem').filter({ hasText: 'Alpha work' });
    await row.waitFor();
    /** Do `action`, whose `method` request the server refuses with `message`. What was `said` there before goes as it starts. */
    const refused = async (method: string, message: string, action: () => Promise<void>, said?: string) => {
      const held = await holdRequests(app, method);
      await action();
      await expect.poll(held.waiting, { timeout: 30_000 }).toBe(1);
      if (said) await page.getByText(said, { exact: true }).waitFor({ state: 'detached' });
      await held.fail(message);
    };
    const pick = async (menu: 'Thread actions' | 'Thread menu', entry: string) => {
      if (menu === 'Thread actions') await row.hover();
      await page.getByRole('button', { name: menu }).click();
      await page.getByRole('menuitem', { name: entry }).click();
    };
    const rename = async (name: string) => {
      const field = page.getByRole('textbox', { name: 'Thread name' });
      await field.fill(name);
      await field.press('Enter');
    };

    // From the row's menu: the list says it, and the old name is back.
    await refused('thread/name/set', 'refused: list rename', async () => {
      await pick('Thread actions', 'Rename');
      await rename('Other name');
    });
    await list.getByText('refused: list rename', { exact: true }).waitFor();
    await row.waitFor();
    await refused('thread/delete', 'refused: list delete', () => pick('Thread actions', 'Delete'), 'refused: list rename');
    await list.getByText('refused: list delete', { exact: true }).waitFor();

    // From the open thread's menu: above its conversation.
    await row.getByRole('button', { name: /Alpha work/ }).click();
    const title = page.getByRole('heading', { level: 1, name: 'Alpha work' });
    await title.waitFor();
    await refused('thread/name/set', 'refused: title rename', async () => {
      await title.click();
      await rename('Other name');
    });
    await page.getByText('refused: title rename', { exact: true }).waitFor();
    await title.waitFor();
    await refused('thread/delete', 'refused: title delete', () => pick('Thread menu', 'Delete'), 'refused: title rename');
    await page.getByText('refused: title delete', { exact: true }).waitFor();

    // An archived thread's Delete, in the Archived list.
    await client.request('thread/archive', { threadId: thread.id });
    await list.getByRole('button', { name: 'Archived', exact: true }).click();
    await row.waitFor();
    await refused('thread/delete', 'refused: archived delete', () => pick('Thread actions', 'Delete'), 'refused: list delete');
    await list.getByTestId('archived-list').getByText('refused: archived delete', { exact: true }).waitFor();
  });

  it('shows why Rename, Archive or Delete failed on a thread that could not be opened, without the Electron prefix', async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    client = new KodaClient();
    await client.connect(socketOf(home));
    await client.request('initialize', { clientInfo: { name: 'other-client', version: '0' } });
    const { thread } = await client.request<{ thread: { id: string } }>('thread/start', { cwd: folder(home, 'alpha') });
    await client.request('thread/name/set', { threadId: thread.id, name: 'Alpha work' });
    await app.evaluate(({ dialog }) => {
      dialog.showMessageBox = (async () => ({ response: 0, checkboxChecked: false })) as typeof dialog.showMessageBox;
    });

    const row = page.getByRole('navigation').getByRole('listitem').filter({ hasText: 'Alpha work' });
    await row.waitFor();
    const refused = async (method: string, message: string, action: () => Promise<void>) => {
      const held = await holdRequests(app, method);
      await action();
      await expect.poll(held.waiting, { timeout: 30_000 }).toBe(1);
      await held.fail(message);
    };
    const pick = async (entry: string) => {
      await page.getByRole('button', { name: 'Thread menu' }).click();
      await page.getByRole('menuitem', { name: entry }).click();
    };

    // Opening the thread fails: the reason shows without Electron's prefix.
    await refused('thread/resume', 'already has an active writer', () => row.getByRole('button', { name: /Alpha work/ }).click());
    await page.getByText('already has an active writer', { exact: true }).waitFor();

    // Rename, Archive and Delete failures each replace the previous message, without the prefix.
    await refused('thread/name/set', 'refused: unopened rename', async () => {
      await pick('Rename');
      const field = page.getByRole('textbox', { name: 'Thread name' });
      await field.fill('Other name');
      await field.press('Enter');
    });
    await page.getByText('refused: unopened rename', { exact: true }).waitFor();

    await refused('thread/archive', 'refused: unopened archive', () => pick('Archive'));
    await page.getByText('refused: unopened archive', { exact: true }).waitFor();

    await refused('thread/delete', 'refused: unopened delete', () => pick('Delete'));
    await page.getByText('refused: unopened delete', { exact: true }).waitFor();
  });
});
