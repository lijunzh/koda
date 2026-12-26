// Archiving a thread, as Claude Code's desktop app does: Archive in a
// thread's menu puts it away, the Archived list shows it, an archived
// thread opens to read with Unarchive, and Unarchive brings it back.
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

describe.skipIf(!koda)('archive', () => {
  it('puts a thread away, shows it under Archived to read, and brings it back', async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([{ text: 'First answer.' }, { text: 'Second answer.' }, { text: 'Third answer.' }]);
    useModel(home, model);
    const project = path.join(home, 'project');
    mkdirSync(project);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));

    const reply = (text: string) => page.getByTestId('agent-message').filter({ hasText: text });
    const ask = async (prompt: string, answer: string) => {
      await page.getByRole('button', { name: 'New thread' }).click();
      await expect.poll(() => page.getByTestId('agent-message').count()).toBe(0);
      const box = page.getByRole('textbox', { name: 'Prompt' });
      await box.fill(prompt);
      await box.press('Enter');
      await reply(answer).waitFor({ timeout: 30_000 });
    };
    await ask('Alpha question', 'First answer.');
    await ask('Beta question', 'Second answer.');

    const list = page.getByRole('navigation');
    const threads = list.getByTestId('folder-group');
    const archivedList = list.getByTestId('archived-list');

    // Archive from a row's menu: Alpha leaves the list; Beta, open, stays.
    const row = threads.getByRole('listitem').filter({ hasText: 'Alpha question' });
    await row.hover();
    await row.getByRole('button', { name: 'Thread actions' }).click();
    await page.getByRole('menuitem', { name: 'Archive' }).click();
    // Gone once the server has archived it and said so: a request and a broadcast away.
    await expect.poll(() => threads.getByRole('button', { name: /Alpha question/ }).count(), { timeout: 30_000 }).toBe(0);
    expect(await threads.getByRole('button', { name: /Beta question/ }).count()).toBe(1);
    await reply('Second answer.').waitFor();

    // The Archived list has it. Opened, it reads, with Unarchive where the prompt box is.
    await list.getByRole('button', { name: 'Archived', exact: true }).click();
    await archivedList.getByRole('button', { name: /Alpha question/ }).click();
    await reply('First answer.').waitFor({ timeout: 30_000 });
    const bar = page.getByTestId('archived-bar');
    await bar.waitFor();
    expect(await page.getByRole('textbox', { name: 'Prompt' }).count()).toBe(0);

    // Unarchive: the thread opens for work again, and is listed again.
    await bar.getByRole('button', { name: 'Unarchive' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.waitFor({ timeout: 30_000 });
    // The prompt box is there before the server has opened the thread: the
    // conversation shows once it is open. (Enter before that waits for it; see opening.test.ts.)
    await reply('First answer.').waitFor({ timeout: 30_000 });
    // The Archived list is asked for again after the server says it was unarchived.
    await expect.poll(() => archivedList.getByRole('button', { name: /Alpha question/ }).count(), { timeout: 30_000 }).toBe(0);
    await list.getByRole('button', { name: 'Archived', exact: true }).click();
    await threads.getByRole('button', { name: /Alpha question/ }).waitFor();
    await box.fill('Alpha again');
    await box.press('Enter');
    await reply('Third answer.').waitFor({ timeout: 30_000 });

    // Archive from the title's menu: the open thread is put away and its pane is a new thread.
    await page.getByRole('button', { name: 'Thread menu' }).click();
    await page.getByRole('menuitem', { name: 'Archive' }).click();
    await page.getByTestId('new-thread').waitFor({ timeout: 30_000 });
    await expect.poll(() => threads.getByRole('button', { name: /Alpha question/ }).count()).toBe(0);

    // Unarchive from the Archived list's menu, without opening it.
    await list.getByRole('button', { name: 'Archived', exact: true }).click();
    const archivedRow = archivedList.getByRole('listitem').filter({ hasText: 'Alpha question' });
    await archivedRow.hover();
    await archivedRow.getByRole('button', { name: 'Thread actions' }).click();
    await page.getByRole('menuitem', { name: 'Unarchive' }).click();
    await archivedList.getByText('No archived threads.').waitFor();
    await list.getByRole('button', { name: 'Archived', exact: true }).click();
    await threads.getByRole('button', { name: /Alpha question/ }).waitFor();
  });
});
