// Threads side by side, as Claude Code's split view: right-click a thread
// in the list and open it beside the one open; each pane runs its own
// thread, and closing a pane leaves the other.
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

describe.skipIf(!koda)('split view', () => {
  it('opens a thread beside another, each pane running its own; the list searches and renames', async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([{ text: 'Gamma answer.' }, { text: 'First answer.' }, { text: 'Second answer.' }, { text: 'Third answer.' }]);
    useModel(home, model);
    const project = path.join(home, 'project');
    mkdirSync(project);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));

    const ask = async (prompt: string, reply: string) => {
      await page.getByRole('button', { name: 'New thread' }).click();
      // The new, empty thread has taken the pane.
      await expect.poll(() => page.getByTestId('agent-message').count()).toBe(0);
      const box = page.getByRole('textbox', { name: 'Prompt' });
      await box.fill(prompt);
      await box.press('Enter');
      await page.getByTestId('agent-message').filter({ hasText: reply }).waitFor({ timeout: 30_000 });
    };
    await ask('Gamma question', 'Gamma answer.');
    await ask('Alpha question', 'First answer.');
    await ask('Beta question', 'Second answer.');
    const panes = page.getByTestId('pane');
    expect(await panes.count()).toBe(1);

    const list = page.getByRole('navigation');
    await list.getByRole('button', { name: /Alpha question/ }).click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Open in split view' }).click();
    await expect.poll(() => panes.count()).toBe(2);
    await panes.nth(1).getByTestId('agent-message').filter({ hasText: 'First answer.' }).waitFor({ timeout: 30_000 });
    expect(await panes.nth(0).textContent()).toContain('Second answer.');
    expect(await panes.nth(0).textContent()).not.toContain('First answer.');

    // Clicking a thread already open goes to its pane rather than opening it twice.
    await list.getByRole('button', { name: /Beta question/ }).click();
    expect(await panes.count()).toBe(2);

    // A thread that goes, shown in no pane, leaves the focus where it is.
    const row = (name: RegExp) => list.getByRole('listitem').filter({ hasText: name });
    const focused = () => panes.evaluateAll((all) => all.findIndex((pane) => pane.classList.contains('focused')));
    await panes.nth(1).getByRole('textbox', { name: 'Prompt' }).click();
    expect(await focused()).toBe(1);
    await row(/Gamma question/).hover();
    await row(/Gamma question/).getByRole('button', { name: 'Thread actions' }).click();
    await page.getByRole('menuitem', { name: 'Archive' }).click();
    await expect.poll(() => row(/Gamma question/).count(), { timeout: 30_000 }).toBe(0);
    expect(await focused()).toBe(1);

    // A prompt in the second pane runs in its thread only.
    const second = panes.nth(1).getByRole('textbox', { name: 'Prompt' });
    await second.fill('Alpha again');
    await second.press('Enter');
    await panes.nth(1).getByTestId('agent-message').filter({ hasText: 'Third answer.' }).waitFor({ timeout: 30_000 });
    expect(await panes.nth(0).textContent()).not.toContain('Third answer.');

    // Settings closed gives the cursor to the pane worked in, though nothing
    // in it had it, or what had it has gone.
    const cursorIn = (i: number) => panes.nth(i).getByRole('textbox', { name: 'Prompt' }).evaluate((el) => el === document.activeElement);
    const settings = page.getByTestId('settings');
    for (const key of [null, 'Meta+n']) {
      if (key) await second.click();
      else await panes.nth(1).getByTestId('agent-message').filter({ hasText: 'Third answer.' }).click();
      await page.keyboard.press('Meta+,');
      await settings.waitFor({ timeout: 30_000 });
      if (key) await page.keyboard.press(key);
      if (key) await panes.nth(1).getByTestId('new-thread').waitFor({ timeout: 30_000 });
      await page.keyboard.press('Escape');
      await settings.waitFor({ state: 'detached', timeout: 30_000 });
      await expect.poll(() => cursorIn(1), { timeout: 30_000 }).toBe(true);
    }

    await panes.nth(1).getByRole('button', { name: 'Close pane' }).click();
    await expect.poll(() => panes.count()).toBe(1);
    expect(await panes.nth(0).textContent()).toContain('Second answer.');
    expect(await page.getByRole('button', { name: 'Close pane' }).count()).toBe(0);

    // Option-click opens a thread beside the open one; Cmd+Ctrl+W takes the focused one out again.
    await list.getByRole('button', { name: /Alpha question/ }).click({ modifiers: ['Alt'] });
    await expect.poll(() => panes.count()).toBe(2);
    await page.keyboard.press('Meta+Control+w');
    await expect.poll(() => panes.count()).toBe(1);

    // Search narrows the list by name; Esc brings it back.
    await list.getByRole('button', { name: 'Search' }).click();
    const search = list.getByRole('textbox', { name: 'Search threads' });
    await search.fill('alpha');
    await expect.poll(() => list.getByRole('button', { name: /Beta question/ }).count()).toBe(0);
    expect(await list.getByRole('button', { name: /Alpha question/ }).count()).toBe(1);
    await search.press('Escape');
    await expect.poll(() => list.getByRole('button', { name: /Beta question/ }).count()).toBe(1);

    // A row's menu renames the thread where it is.
    await row(/Alpha question/).hover();
    await row(/Alpha question/).getByRole('button', { name: 'Thread actions' }).click();
    await page.getByRole('menuitem', { name: 'Rename' }).click();
    const name = list.getByRole('textbox', { name: 'Thread name' });
    await name.fill('Alpha renamed');
    await name.press('Enter');
    await list.getByRole('button', { name: /Alpha renamed/ }).waitFor();
  });
});
