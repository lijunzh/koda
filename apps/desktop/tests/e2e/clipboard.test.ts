// Copy writes the system clipboard, against a real `koda serve` and a
// scripted model: a reply's Copy, a code block's Copy and `/copy`. The app's
// page has every permission refused but the clipboard write, which these
// need; with it refused too, each failed without a word. The user's
// clipboard is put back after each test.
import { mkdirSync, realpathSync } from 'node:fs';
import path from 'node:path';
import type { Page } from 'playwright-core';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
import { type Model, scriptedModel, useModel } from './model';

let open: OpenApp | undefined;
let model: Model | undefined;
let kept: string | undefined;
const homes: string[] = [];

afterEach(async () => {
  if (open && kept !== undefined) await open.app.evaluate(({ clipboard }, text) => clipboard.writeText(text), kept);
  kept = undefined;
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
});

const REPLY = 'Run this:\n\n```sh\ncargo test -p koda-core\n```\n\nThen look at the output.';

async function answered(): Promise<Page> {
  const home = scratch();
  homes.push(home);
  model = await scriptedModel([{ text: REPLY }]);
  useModel(home, model);
  const project = path.join(home, 'project');
  mkdirSync(project);
  open = await openApp(home);
  const { app, page } = open;
  kept = await app.evaluate(({ clipboard }) => clipboard.readText());
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  await page.getByRole('button', { name: 'New session' }).click();
  const prompt = page.getByRole('textbox', { name: 'Prompt' });
  await prompt.waitFor({ timeout: 30_000 });
  await prompt.fill('How do I test core?');
  await prompt.press('Enter');
  await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });
  await page.getByTestId('agent-message').filter({ hasText: 'Then look at the output.' }).waitFor({ timeout: 30_000 });
  return page;
}

const clipboard = () => open!.app.evaluate(({ clipboard }) => clipboard.readText());

describe.skipIf(!koda)('copy', () => {
  it("a reply's Copy, a code block's Copy and /copy put the text on the clipboard", async () => {
    const page = await answered();
    const reply = page.getByTestId('agent-message').last();

    await open!.app.evaluate(({ clipboard }) => clipboard.writeText('before'));
    await reply.hover();
    await reply.getByRole('button', { name: 'Copy code' }).click();
    await expect.poll(clipboard).toBe('cargo test -p koda-core');

    await page.getByRole('button', { name: 'Copy message' }).last().click();
    await expect.poll(clipboard).toBe(REPLY);

    await open!.app.evaluate(({ clipboard }) => clipboard.writeText('before'));
    const prompt = page.getByRole('textbox', { name: 'Prompt' });
    await prompt.fill('/copy');
    // Escape closes the command menu, so Enter runs what was typed.
    await prompt.press('Escape');
    await prompt.press('Enter');
    await expect.poll(clipboard).toBe(REPLY);
  });
});
