// The context meter's "Auto-compact at", as Claude Code's: Auto, the window
// and the steps below it; a pick writes Codex's `model_auto_compact_token_limit`
// to config.toml, the open session takes it, and "until auto-compact" follows.
import { existsSync, mkdirSync, readFileSync, realpathSync } from 'node:fs';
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

const configText = (home: string) => {
  const file = path.join(home, 'koda', 'config.toml');
  return existsSync(file) ? readFileSync(file, 'utf8') : '';
};

describe.skipIf(!koda)('auto-compact at', () => {
  it('sets where the session compacts, from the context meter', async () => {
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

    await page.getByTestId('context-meter').click();
    const card = page.getByTestId('auto-compact');
    await card.waitFor({ timeout: 15_000 });
    expect(await page.getByTestId('auto-compact-limit').textContent()).toBe('Auto');
    const until = page.getByTestId('until-compact');
    const before = await until.textContent();

    // The stub's window is 100K: Auto, 100K and 50K.
    await card.getByRole('button', { name: 'Auto-compact at' }).click();
    const menu = page.getByRole('menu', { name: 'Auto-compact at' });
    expect(await menu.getByRole('menuitemradio').allTextContents()).toEqual(['Auto✓', '100K', '50K']);
    await menu.getByRole('menuitemradio', { name: '50K' }).click();
    await expect.poll(() => page.getByTestId('auto-compact-limit').textContent()).toBe('50K');
    expect(configText(home)).toMatch(/model_auto_compact_token_limit = 50000/);
    // The session takes it: what is left before compaction is less than at 85%.
    await expect.poll(() => until.textContent(), { timeout: 15_000 }).not.toBe(before);
    expect(await until.textContent()).toMatch(/^4\d(\.\d)?K until auto-compact$/);

    // Auto is Koda's own again: the key goes.
    await card.getByRole('button', { name: 'Auto-compact at' }).click();
    await page.getByRole('menu', { name: 'Auto-compact at' }).getByRole('menuitemradio', { name: 'Auto' }).click();
    await expect.poll(() => page.getByTestId('auto-compact-limit').textContent()).toBe('Auto');
    expect(configText(home)).not.toMatch(/model_auto_compact_token_limit/);
    await expect.poll(() => until.textContent(), { timeout: 15_000 }).toBe(before);
  });
});
