// Settings' API keys and the keyboard shortcuts, against a real `koda serve`:
// `/key` opens API keys, a key set there is stored and shown as set (never
// shown back), Remove forgets it once confirmed, and Cmd+/ opens the
// shortcut list.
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

describe.skipIf(!koda)('API keys', () => {
  it('/key opens API keys, a key is set and removed, and Cmd+/ shows the shortcuts', async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([{ text: 'Hi.' }]);
    useModel(home, model);
    const project = path.join(home, 'project');
    mkdirSync(project);
    // No Brave Search key from the shell the tests run in.
    open = await openApp(home, { BRAVE_API_KEY: '' });
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.waitFor({ timeout: 30_000 });
    await box.fill('Hello');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hi.' }).waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });

    await box.fill('/key');
    await box.press('Escape');
    await box.press('Enter');
    const keys = page.getByTestId('api-keys');
    await keys.waitFor({ timeout: 30_000 });
    const brave = keys.getByTestId('api-key').filter({ hasText: 'Brave Search' });
    await expect.poll(() => brave.textContent(), { timeout: 30_000 }).toContain('Not set');
    await brave.getByRole('button', { name: 'Set key' }).click();
    await brave.getByLabel('API key for Brave Search (WebSearch)').fill('test-brave-key');
    await brave.getByRole('button', { name: 'Save' }).click();
    await expect.poll(() => brave.textContent(), { timeout: 30_000 }).toContain('Set ·');
    expect(await keys.textContent()).not.toContain('test-brave-key');
    // Removing asks in a system dialog first: answered Remove here.
    await app.evaluate(({ dialog }) => {
      dialog.showMessageBox = (async () => ({ response: 0, checkboxChecked: false })) as typeof dialog.showMessageBox;
    });
    await brave.getByRole('button', { name: 'Remove' }).click();
    await expect.poll(() => brave.textContent(), { timeout: 30_000 }).toContain('Not set');

    // Cmd+/ opens the shortcut list, which names itself.
    await page.keyboard.press('Escape');
    await page.getByTestId('settings').waitFor({ state: 'detached', timeout: 30_000 });
    await page.keyboard.press('Meta+/');
    await expect.poll(() => page.getByTestId('settings').textContent(), { timeout: 30_000 }).toContain('Show keyboard shortcuts');
  });
});
