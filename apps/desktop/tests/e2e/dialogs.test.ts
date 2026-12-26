// What is opened over the conversation while a turn runs: Esc closes it and
// leaves the turn running, though the prompt box had the cursor, and nothing
// that compacts stops the turn.
import { mkdirSync, realpathSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
import { gate, type Model, scriptedModel, useModel } from './model';

let open: OpenApp | undefined;
let model: Model | undefined;
const homes: string[] = [];

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
});

describe.skipIf(!koda)('a running turn', () => {
  it('goes on as a dialog closes with Esc, and as Compact is asked for', async () => {
    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(project);
    const held = gate();
    model = await scriptedModel([{ text: 'First reply.' }, { text: 'Second reply.', after: held }]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByTestId('new-session').waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('first');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'First reply.' }).waitFor({ timeout: 30_000 });
    await prompt.fill('second');
    await prompt.press('Enter');
    // The model has the request, and answers once the gate opens.
    await expect.poll(() => model!.calls(), { timeout: 30_000 }).toBe(2);

    const typed = (command: string) => async () => {
      await prompt.pressSequentially(command);
      await prompt.press('Enter');
    };
    const dialogs: Array<[string, () => Promise<void>]> = [
      ['settings', () => prompt.press('Meta+,')],
      ['settings', () => prompt.press('Meta+/')],
      ['agents-dialog', typed('/agents')],
      ['mcp-dialog', typed('/mcp')],
    ];
    const focused = () => prompt.evaluate((el) => el === document.activeElement);
    for (const [name, show] of dialogs) {
      await prompt.click();
      await show();
      const dialog = page.getByTestId(name);
      await dialog.waitFor({ timeout: 30_000 });
      // It has the keys: what is typed doesn't go to the prompt behind it.
      await page.keyboard.type('x');
      expect(await prompt.inputValue(), name).toBe('');
      await page.keyboard.press('Escape');
      await dialog.waitFor({ state: 'detached', timeout: 30_000 });
      await expect.poll(focused, { timeout: 30_000 }).toBe(true);
    }

    const wait = page.getByText('A turn is running: compact when it ends.');
    await page.getByRole('button', { name: 'Session menu' }).click();
    await page.getByRole('menuitem', { name: /^Compact/ }).click();
    await wait.waitFor({ timeout: 30_000 });
    await typed('/context')();
    const meter = page.getByRole('dialog', { name: 'Context' });
    await meter.getByRole('button', { name: 'Compact session' }).click();
    await meter.getByText('A turn is running: compact when it ends.').waitFor({ timeout: 30_000 });

    held.open();
    await page.getByTestId('agent-message').filter({ hasText: 'Second reply.' }).waitFor({ timeout: 30_000 });
    expect(await page.getByTestId('turn-note').count()).toBe(0);
  });
});
