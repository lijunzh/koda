// Messages between projects, against a real `koda serve` and a scripted model:
// one is shown whole before it goes, changed, sent, and arrives marked as from
// another thread.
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

describe.skipIf(!koda)('a message to another project', () => {
  it('goes as the user changed it, and arrives as from the other thread', async () => {
    const home = scratch();
    homes.push(home);
    const send = {
      tool: 'StartThread',
      args: { title: 'Earlier rain alerts', project: 'Weather app', message: 'Phones warn earlier.', request: 'Pass it on to Weather app' },
    };
    // Both threads ask the model once the message has gone, in either order.
    const arrived = 'A message from another of the user';
    model = await scriptedModel([send, { text: 'Passed on.' }, { text: 'Looked at it.', to: arrived }]);
    useModel(home, model);
    const folder = path.join(home, 'work');
    mkdirSync(folder);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(folder));
    for (const name of ['Weather app', 'Reading club']) {
      await page.getByRole('button', { name: 'New project' }).click();
      const form = page.getByTestId('project-dialog');
      await form.getByLabel('Name', { exact: true }).fill(name);
      await form.getByRole('button', { name: 'Open folder…' }).click();
      await form.getByRole('radio', { checked: true }).waitFor();
      await form.getByRole('button', { name: 'Create project' }).click();
      await page.getByTestId('project-page').getByRole('heading', { name }).waitFor();
    }
    const box = page.getByTestId('project-page').getByRole('textbox', { name: 'Prompt' });
    await box.fill('This could fix our late alerts. Pass it on to Weather app.');
    await box.press('Enter');

    const card = page.getByTestId('message-approval');
    await card.getByText('Send this to Weather app?').waitFor({ timeout: 30_000 });
    await card.getByText('This could fix our late alerts. Pass it on to Weather app.').waitFor();
    await card.getByText('Weather app can’t open it.').waitFor();
    await card.getByText(/ · Reading club/).waitFor();
    // Esc leaves the form and answers nothing.
    await card.getByRole('button', { name: 'Change the text first' }).click();
    await page.keyboard.press('Escape');
    await card.getByRole('button', { name: 'Change the text first' }).click();
    // Letters that answer the card are text here, and ⌘↵ sends.
    const text = card.getByLabel('Written by Koda');
    await text.fill('');
    await text.pressSequentially('Cab phones warn 20 minutes earlier.');
    await text.press('Control+Enter');

    // Where it went leads to it, and there it isn't the user's prompt.
    const sent = page.getByTestId('sent-message');
    await sent.getByRole('button', { name: 'Earlier rain alerts' }).click({ timeout: 30_000 });
    const received = page.getByTestId('received-message');
    await received.getByText('Cab phones warn 20 minutes earlier.').waitFor({ timeout: 30_000 });
    expect(await received.textContent()).toContain('Reading club');
    expect(await received.getByText('Your words there').count()).toBe(1);
    await page.getByTestId('agent-message').getByText('Looked at it.').waitFor({ timeout: 30_000 });
    const told = model.bodies().filter((body) => body.includes(arrived));
    expect(told[0]).toContain('Cab phones warn 20 minutes earlier.');
  });
});
