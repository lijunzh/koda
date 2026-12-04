// The Environment card's Instructions and Memory, as Claude Code's desktop
// app has them, against a real `koda serve` and a scripted model.
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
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

describe.skipIf(!koda)('Instructions and Memory', () => {
  it("opens the folder's instruction file in Files, and edits Koda's notes", async () => {
    const page = await session([{ text: 'Hi.' }], (project) => writeFileSync(path.join(project, 'AGENTS.md'), 'Use tabs.\n'));
    const card = page.getByTestId('env-memory');
    await card.getByRole('button', { name: /Memory/ }).click();
    const editor = page.getByTestId('notes-editor');
    await editor.locator('.cm-content').click();
    await page.keyboard.type('## Build\nuse make');
    await editor.getByRole('button', { name: 'Save' }).click();
    await expect.poll(() => editor.locator('footer').textContent(), { timeout: 30_000 }).toContain('Saved.');
    await editor.getByRole('button', { name: 'Close' }).click();

    // Instructions opens the folder's AGENTS.md in Files (the side panel
    // opening puts the Activity panel away, as in Claude Code's app).
    await card.getByRole('button', { name: /Instructions/ }).click();
    await expect.poll(() => page.locator('.cm-content').first().textContent(), { timeout: 30_000 }).toContain('Use tabs.');

    // `/memory` opens it again, and reads what was saved.
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('/memory');
    await box.press('Escape');
    await box.press('Enter');
    await expect.poll(() => page.getByTestId('notes-editor').locator('.cm-content').textContent(), { timeout: 30_000 }).toContain(
      'use make',
    );
  });

  it('drafts the instructions when the folder has none, with the TUI\'s /init words', async () => {
    const page = await session([{ text: 'Hi.' }, { text: 'Drafted.' }]);
    await page.getByTestId('env-memory').getByRole('button', { name: 'Draft for me' }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Drafted.' }).waitFor({ timeout: 30_000 });
    expect(JSON.stringify(model!.bodies().at(-1))).toContain('Create an AGENTS.md file at the root of this project');
  });
});
