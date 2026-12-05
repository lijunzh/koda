// The prompt box's history, as Claude Code's: ↑ recalls earlier prompts,
// the TUI's included (they share Koda's history.jsonl), a sent prompt is
// added to it, and Ctrl+R searches it.
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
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

describe.skipIf(!koda)('the prompt history', () => {
  it('recalls with ↑, adds what is sent, and searches with Ctrl+R', async () => {
    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(project);
    model = await scriptedModel([{ text: 'Done.' }]);
    useModel(home, model);
    const file = path.join(home, 'koda', 'history.jsonl');
    writeFileSync(file, '{"session_id":"tui","ts":1,"text":"typed in the TUI"}\n');
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New session' }).click();
    const first = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await first.fill('count the files');
    await first.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Done.' }).waitFor({ timeout: 30_000 });
    await expect.poll(() => readFileSync(file, 'utf8')).toMatch(/"text":"count the files"/);

    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.click();
    await prompt.fill('half typed');
    await prompt.press('ArrowUp');
    await expect.poll(() => prompt.inputValue()).toBe('count the files');
    await prompt.press('ArrowUp');
    await expect.poll(() => prompt.inputValue()).toBe('typed in the TUI');
    await prompt.press('ArrowDown');
    await prompt.press('ArrowDown');
    await expect.poll(() => prompt.inputValue()).toBe('half typed');

    await prompt.fill('');
    await prompt.press('Control+r');
    const search = page.getByTestId('history-search');
    await search.getByRole('textbox', { name: 'Search earlier prompts' }).fill('tui');
    expect(await search.getByRole('option').allTextContents()).toEqual(['typed in the TUI']);
    await search.getByRole('textbox', { name: 'Search earlier prompts' }).press('Enter');
    await expect.poll(() => prompt.inputValue()).toBe('typed in the TUI');
    expect(await search.count()).toBe(0);
  });
});
