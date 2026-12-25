// The Environment card's Instructions and `/memory`, as Claude Code's desktop
// app has them, against a real `koda serve` and a scripted model.
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
import { type Model, type Reply, scriptedModel, useModel } from './model';

let open: OpenApp | undefined;
let model: Model | undefined;
const homes: string[] = [];

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
});

async function session(replies: Reply[], setUp?: (project: string) => void) {
  const home = scratch();
  homes.push(home);
  model = await scriptedModel(replies);
  useModel(home, model);
  const project = path.join(home, 'project');
  mkdirSync(project);
  setUp?.(project);
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  await page.getByRole('button', { name: 'New session' }).click();
  const box = page.getByRole('textbox', { name: 'Prompt' });
  await box.waitFor({ timeout: 30_000 });
  // A session opens with its first prompt.
  await box.fill('Hello');
  await box.press('Enter');
  await page.getByTestId('agent-message').first().waitFor({ timeout: 30_000 });
  await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });
  return page;
}

describe.skipIf(!koda)('Instructions and /memory', () => {
  it("opens the folder's instruction file in a window, saves it, and has the user's own a click away", async () => {
    let project = '';
    const page = await session([{ text: 'Hi.' }], (folder) => {
      project = folder;
      writeFileSync(path.join(folder, 'AGENTS.md'), 'Use tabs.\n');
    });
    const row = page.getByTestId('env-instructions');
    await expect.poll(() => row.textContent()).toBe('Instructions');
    await row.click();
    const window = page.getByRole('dialog', { name: 'Instructions for project' });
    const text = window.getByRole('textbox');
    await expect.poll(() => text.inputValue(), { timeout: 30_000 }).toBe('Use tabs.\n');
    expect(await window.getByRole('button', { name: 'Draft for me' }).count()).toBe(0);
    const save = window.getByRole('button', { name: 'Save' });
    expect(await save.isDisabled()).toBe(true);
    await text.fill('Use spaces.\n');
    // Closing would lose it: asked first.
    await page.keyboard.press('Escape');
    await window.getByRole('button', { name: 'Keep editing' }).click();
    await save.click();
    await window.getByRole('status').filter({ hasText: 'Saved.' }).waitFor();
    expect(readFileSync(path.join(project, 'AGENTS.md'), 'utf8')).toBe('Use spaces.\n');

    // Taken away without its question, the text is kept. The file changed
    // meanwhile, with other line endings: said first, then replaced in those.
    await text.fill('Kept.\n');
    await page.keyboard.press('Meta+n');
    await expect.poll(() => window.count()).toBe(0);
    writeFileSync(path.join(project, 'AGENTS.md'), 'Another hand.\r\n');
    await page.getByRole('navigation').getByRole('button', { name: /^Hello/ }).first().click();
    await row.click();
    await expect.poll(() => text.inputValue(), { timeout: 30_000 }).toBe('Kept.\n');
    const warning = window.getByRole('status').filter({ hasText: 'changed on disk' });
    await warning.waitFor();
    // Typing doesn't put that away, nor does leaving again.
    await text.fill('Kept!\n');
    await page.keyboard.press('Meta+n');
    await expect.poll(() => window.count()).toBe(0);
    await page.getByRole('navigation').getByRole('button', { name: /^Hello/ }).first().click();
    await row.click();
    await expect.poll(() => text.inputValue(), { timeout: 30_000 }).toBe('Kept!\n');
    await warning.waitFor();
    await text.fill('Kept.\n');
    await save.click();
    await window.getByRole('status').filter({ hasText: 'Saved.' }).waitFor();
    expect(readFileSync(path.join(project, 'AGENTS.md'), 'utf8')).toBe('Kept.\r\n');
    // Changed under the open window: Cmd+S from the question about leaving
    // is refused and says why, held or not, and only the next one replaces it.
    await text.fill('Mine.\n');
    writeFileSync(path.join(project, 'AGENTS.md'), 'Third hand.\n');
    await page.keyboard.press('Escape');
    await window.getByRole('button', { name: 'Keep editing' }).waitFor();
    await page.keyboard.down('Meta');
    await page.keyboard.down('s');
    await warning.waitFor();
    await page.keyboard.down('s');
    await page.keyboard.up('s');
    await page.keyboard.press('Escape');
    await window.getByRole('button', { name: 'Keep editing' }).waitFor();
    await page.keyboard.press('s');
    await warning.waitFor();
    expect(readFileSync(path.join(project, 'AGENTS.md'), 'utf8')).toBe('Third hand.\n');
    await page.keyboard.press('s');
    await page.keyboard.up('Meta');
    await window.getByRole('status').filter({ hasText: 'Saved.' }).waitFor();
    expect(readFileSync(path.join(project, 'AGENTS.md'), 'utf8')).toBe('Mine.\n');
    await text.fill('Kept.\n');
    await save.click();
    await window.getByRole('status').filter({ hasText: 'Saved.' }).waitFor();

    // Cleared but there still: nothing to draft.
    await text.fill('');
    expect(await window.getByRole('button', { name: 'Draft for me' }).count()).toBe(0);
    await page.keyboard.press('Escape');
    await window.getByRole('button', { name: 'Discard' }).click();
    await row.click();
    await expect.poll(() => text.inputValue(), { timeout: 30_000 }).toBe('Kept.\n');

    await window.getByRole('button', { name: 'Personal instructions' }).click();
    const own = page.getByRole('dialog', { name: 'Personal instructions' });
    await own.getByText('Created when you save').waitFor();
    await own.getByRole('textbox').fill('Be brief.\n');
    await own.getByRole('button', { name: 'Save' }).click();
    await own.getByRole('status').filter({ hasText: 'Saved.' }).waitFor();
    expect(readFileSync(path.join(homes.at(-1)!, 'koda', 'AGENTS.md'), 'utf8')).toBe('Be brief.\n');
    await page.keyboard.press('Escape');
    await expect.poll(() => own.count()).toBe(0);

    // `/memory` opens it too.
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('/memory');
    await box.press('Escape');
    await box.press('Enter');
    await expect.poll(() => text.inputValue(), { timeout: 30_000 }).toBe('Kept.\n');
  });

  it('drafts the instructions when the folder has none, with the TUI\'s /init words', async () => {
    const page = await session([{ text: 'Hi.' }, { text: 'Drafted.' }]);
    const row = page.getByTestId('env-instructions');
    await expect.poll(() => row.textContent()).toBe('InstructionsAdd');
    await row.click();
    // A stray space isn't text to keep over what the model writes.
    await page.getByRole('dialog').getByRole('textbox').fill(' ');
    await page.getByRole('button', { name: 'Draft for me' }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Drafted.' }).waitFor({ timeout: 30_000 });
    expect(await page.getByRole('dialog').count()).toBe(0);
    expect(await page.evaluate(() => localStorage.getItem('koda.instructions'))).toBe('{}');
    expect(JSON.stringify(model!.bodies().at(-1))).toContain('Create an AGENTS.md file at the root of this project');
  });
});
