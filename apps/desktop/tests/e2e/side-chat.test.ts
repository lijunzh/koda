// The side chat, as Claude Code's desktop app has one: Cmd+; opens it in the
// side panel, it answers from the session's history without adding to it,
// `/btw` asks in it from the prompt box, and closing its tab deletes it.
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

interface TestSideChats {
  size: number;
}

describe.skipIf(!koda)('the side chat', () => {
  it('answers beside the session, leaves it alone, and goes when closed', async () => {
    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(project);
    model = await scriptedModel([
      { text: 'The retries live in config.toml.' },
      { text: 'Side answer: three retries.' },
      { text: 'Another side answer.' },
    ]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New session' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Where are the retries set?');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'config.toml' }).waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });

    // Cmd+; opens it in the side panel, empty: "No messages yet".
    await prompt.click();
    await page.keyboard.press('Meta+;');
    const side = page.getByTestId('side-chat');
    await side.getByText('No messages yet').waitFor({ timeout: 15_000 });
    expect(await page.getByRole('tab', { name: /Side chat/ }).getAttribute('aria-selected')).toBe('true');

    // A question there is answered there, from the session's history.
    const ask = page.getByRole('textbox', { name: 'Side chat prompt' });
    expect(await ask.getAttribute('placeholder')).toBe('Ask a quick question');
    await ask.fill('How many retries?');
    await ask.press('Enter');
    await side.getByTestId('agent-message').filter({ hasText: 'Side answer' }).waitFor({ timeout: 30_000 });
    // The question shows as typed, without Codex's boundary, and the
    // session's own turn isn't repeated in it.
    expect(await side.getByTestId('user-message').allTextContents()).toEqual(['How many retries?']);
    expect(await side.getByText('config.toml').count()).toBe(0);
    // The request carried the session's history, the side instructions and the boundary.
    const sent = model.bodies()[1];
    expect(sent).toContain('Where are the retries set?');
    expect(sent).toContain('You are in a side conversation');
    expect(sent).toContain('side_conversation_boundary');
    // The session itself is as it was.
    const main = page.getByTestId('session-view').getByTestId('transcript').first();
    expect(await main.getByText('Side answer').count()).toBe(0);

    // Closing its tab deletes it.
    expect(await app.evaluate(() => (globalThis as unknown as { kodaTestSideChats: TestSideChats }).kodaTestSideChats.size)).toBe(1);
    await page.getByRole('button', { name: 'Close Side chat' }).click();
    await expect
      .poll(() => app.evaluate(() => (globalThis as unknown as { kodaTestSideChats: TestSideChats }).kodaTestSideChats.size))
      .toBe(0);

    // `/btw` with a question opens a new one and asks it there.
    await prompt.fill('/btw anything else?');
    await prompt.press('Enter');
    await side.getByTestId('agent-message').filter({ hasText: 'Another side answer.' }).waitFor({ timeout: 30_000 });
    expect(await side.getByTestId('user-message').allTextContents()).toEqual(['anything else?']);
    expect(await prompt.inputValue()).toBe('');
    expect(await main.getByText('anything else?').count()).toBe(0);
  });
});
