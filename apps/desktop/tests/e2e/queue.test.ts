// Queueing a prompt while a turn runs, as Claude Code's desktop app does
// with ⌘↩ (and Codex's Tab): it waits above the box, ↑ takes it back, and
// it goes out as the next turn once the running one completes; a stopped
// turn gives it back to the box.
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

async function start(replies: Parameters<typeof scriptedModel>[0]) {
  const home = scratch();
  homes.push(home);
  const project = path.join(home, 'project');
  mkdirSync(project);
  model = await scriptedModel(replies);
  useModel(home, model);
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  await page.getByRole('button', { name: 'New session' }).click();
  const first = page.getByRole('textbox', { name: 'Prompt', exact: true });
  await first.fill('first');
  await first.press('Enter');
  await page.getByTestId('working').waitFor({ timeout: 30_000 });
  return page;
}

describe.skipIf(!koda)('queueing a prompt', () => {
  it('holds it with ⌘↩, takes it back with ↑, and sends it once the turn completes', async () => {
    const held = gate();
    const page = await start([{ text: 'First reply.', after: held }, { text: 'Second reply.' }]);
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    expect(await prompt.getAttribute('placeholder')).toContain('⌘↩ to queue');
    await prompt.fill('second');
    await prompt.press('Meta+Enter');
    const queued = page.getByTestId('queued');
    await expect.poll(() => queued.locator('.queued-text').allTextContents()).toEqual(['second']);
    expect(await prompt.inputValue()).toBe('');

    // ↑ in the empty box takes it back to edit.
    await prompt.press('ArrowUp');
    await expect.poll(() => prompt.inputValue()).toBe('second');
    expect(await queued.count()).toBe(0);
    await prompt.press('Meta+Enter');
    await expect.poll(() => queued.locator('.queued-text').allTextContents()).toEqual(['second']);

    held.open();
    await page.getByTestId('agent-message').filter({ hasText: 'Second reply.' }).waitFor({ timeout: 30_000 });
    expect(await page.getByTestId('user-message').allTextContents()).toEqual(['first', 'second']);
    expect(await queued.count()).toBe(0);
  });

  it('gives queued prompts back to the box when the turn is stopped', async () => {
    const held = gate();
    const page = await start([{ text: 'Never.', after: held }]);
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('later');
    await prompt.press('Meta+Enter');
    await page.getByTestId('queued').waitFor();
    await page.getByRole('button', { name: 'Stop' }).click();
    await expect.poll(() => prompt.inputValue(), { timeout: 30_000 }).toBe('later');
    expect(await page.getByTestId('queued').count()).toBe(0);
    held.open();
  });
});
