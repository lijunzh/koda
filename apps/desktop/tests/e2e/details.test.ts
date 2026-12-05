// The Activity panel beside a session, against a real `koda serve` and a
// scripted model, as Claude Code's desktop app has it: docked beside the
// conversation while the side panel is closed, and with the side panel open
// a card over the conversation that only its button shows. The window's width
// never shows it or hides it (it once came back when the window was widened).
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

describe.skipIf(!koda)('the Activity panel', () => {
  it('docks with the side panel closed, and floats only at its button with it open, whatever the width', async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([{ text: 'Done.' }]);
    useModel(home, model);
    const project = path.join(home, 'project');
    mkdirSync(project);
    open = await openApp(home);
    const { app, page } = open;
    const width = (w: number) =>
      app.evaluate(({ BrowserWindow }, w) => {
        const win = BrowserWindow.getAllWindows()[0];
        win.setBounds({ ...win.getBounds(), width: w });
      }, w);
    await width(1300);
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Hello');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Done.' }).waitFor({ timeout: 30_000 });

    const panel = page.getByTestId('details');
    const button = page.locator('header').getByRole('button', { name: 'Activity panel' });
    const floating = async () => ((await panel.getAttribute('class')) ?? '').includes('floating');

    // Side panel closed: docked, by its setting.
    await panel.waitFor();
    expect(await floating()).toBe(false);
    expect(await button.getAttribute('aria-pressed')).toBe('true');

    // Side panel open: no card until the button is pressed, at any width.
    await page.locator('header').getByRole('button', { name: 'Side panel' }).click();
    await expect.poll(() => panel.count()).toBe(0);
    expect(await button.getAttribute('aria-pressed')).toBe('false');
    await width(1800);
    await page.waitForTimeout(300);
    expect(await panel.count()).toBe(0);

    await button.click();
    await panel.waitFor();
    expect(await floating()).toBe(true);
    expect(await button.getAttribute('aria-pressed')).toBe('true');
    await width(1000);
    await page.waitForTimeout(300);
    expect(await panel.isVisible()).toBe(true);
    await button.click();
    await expect.poll(() => panel.count()).toBe(0);

    // Side panel closed again: docked again, without the button (at a
    // width with room for it: a narrow pane keeps the room for the text).
    await width(1300);
    // Open, the side panel hides from the end of its own tab row.
    await page.getByTestId('side-panel').getByRole('button', { name: 'Hide side panel' }).click();
    await panel.waitFor();
    expect(await floating()).toBe(false);
  });
});
