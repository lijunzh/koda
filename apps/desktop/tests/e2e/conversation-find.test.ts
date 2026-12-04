// Find in the conversation, as Codex's app finds with Cmd+F in a thread: the
// bar says how many matches and which, Enter goes on, Esc closes.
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

describe.skipIf(!koda)('find in the conversation', () => {
  it('finds what the conversation says, match by match', async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    const project = realpathSync(path.join(home, 'project'));
    model = await scriptedModel([{ text: 'The wombat sleeps.' }, { text: 'A wombat digs; another wombat eats.' }]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, project);
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Tell me about one');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'The wombat sleeps.' }).waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });
    await box.fill('And more');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'another wombat' }).waitFor({ timeout: 30_000 });

    await box.focus();
    await page.keyboard.press('ControlOrMeta+f');
    const find = page.getByRole('textbox', { name: 'Find in conversation' });
    await find.waitFor({ timeout: 30_000 });
    await find.fill('WOMBAT');
    const count = page.getByTestId('conversation-find-count');
    await expect.poll(() => count.textContent()).toBe('1 of 3');
    await find.press('Enter');
    await expect.poll(() => count.textContent()).toBe('2 of 3');
    await find.press('Shift+Enter');
    await find.press('Shift+Enter');
    await expect.poll(() => count.textContent()).toBe('3 of 3');
    await find.fill('nowhere at all');
    await expect.poll(() => count.textContent()).toBe('No results');
    await find.press('Escape');
    expect(await page.getByTestId('conversation-find').count()).toBe(0);
  });
});
