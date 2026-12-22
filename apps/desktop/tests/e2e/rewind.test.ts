// `/rewind` in the app, against a real `koda serve` and a scripted model:
// turns come out of the conversation (`session/revert`), the prompt goes
// back in the box, and the next prompt goes out without them.
import { mkdirSync, realpathSync } from 'node:fs';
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

async function session(replies: Reply[]) {
  const home = scratch();
  homes.push(home);
  model = await scriptedModel(replies);
  useModel(home, model);
  const project = path.join(home, 'project');
  mkdirSync(project);
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  await page.getByRole('button', { name: 'New session' }).click();
  await page.getByRole('textbox', { name: 'Prompt' }).waitFor({ timeout: 30_000 });
  return page;
}

describe.skipIf(!koda)('/rewind', () => {
  it('takes turns out, puts the prompt back, and the model never sees them again', async () => {
    const page = await session([{ text: 'One.' }, { text: 'Two.' }, { text: 'Three.' }, { text: 'Four.' }]);
    const box = page.getByRole('textbox', { name: 'Prompt' });
    const say = async (prompt: string, reply: string) => {
      await box.fill(prompt);
      await box.press('Enter');
      await page.getByTestId('agent-message').filter({ hasText: reply }).first().waitFor({ timeout: 30_000 });
      await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });
    };
    await say('first prompt', 'One.');
    await say('second prompt', 'Two.');
    await say('third prompt', 'Three.');

    // `/rewind` alone: the newest prompt is picked first; pick the second
    // instead; it and the third go.
    await box.fill('/rewind');
    // The `/` menu is open on a bare command: closed first, as a person would.
    await box.press('Escape');
    await box.press('Enter');
    const picker = page.getByTestId('rewind');
    expect(await picker.getByRole('option', { selected: true }).textContent()).toBe('third prompt');
    await picker.getByRole('button', { name: 'second prompt' }).click();
    expect(await picker.textContent()).toContain('and the 1 after it');
    await picker.getByRole('button', { name: 'Rewind' }).click();
    await page.getByTestId('turn-note').filter({ hasText: 'Took the last 2 turns out' }).waitFor({ timeout: 30_000 });
    expect((await page.getByTestId('agent-message').allTextContents()).map((t) => t.replace(/Copy$/, ''))).toEqual(['One.']);
    expect(await box.inputValue()).toBe('second prompt');

    // The next prompt goes out without them.
    await box.fill('');
    await say('fourth prompt', 'Four.');
    const sent = JSON.stringify(model!.bodies().at(-1));
    expect(sent).toContain('first prompt');
    expect(sent).toContain('fourth prompt');
    expect(sent).not.toContain('second prompt');
    expect(sent).not.toContain('Three.');

    // `/rewind 1` takes the last one out, as the TUI's.
    await box.fill('/rewind 1');
    await box.press('Enter');
    await page.getByTestId('turn-note').filter({ hasText: 'Took the last turn out' }).waitFor({ timeout: 30_000 });
    expect((await page.getByTestId('agent-message').allTextContents()).map((t) => t.replace(/Copy$/, ''))).toEqual(['One.']);
    expect(await box.inputValue()).toBe('fourth prompt');
  });

  it('opens on Esc twice in the empty box, and takes ↑, ↓, Enter and Esc', async () => {
    const page = await session([{ text: 'One.' }, { text: 'Two.' }, { text: 'Three.' }]);
    const box = page.getByRole('textbox', { name: 'Prompt' });
    const say = async (prompt: string, reply: string) => {
      await box.fill(prompt);
      await box.press('Enter');
      await page.getByTestId('agent-message').filter({ hasText: reply }).first().waitFor({ timeout: 30_000 });
      await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });
    };
    const picker = page.getByTestId('rewind');
    const picked = () => picker.getByRole('option', { selected: true }).textContent();
    // The page's clock stands still, so a slow runner can't split the two
    // presses past the window they must fall in.
    await page.clock.setFixedTime(Date.now());

    await say('first prompt', 'One.');
    await say('second prompt', 'Two.');
    await say('third prompt', 'Three.');
    // Esc twice opens the list; Esc there closes it, and the box has the keys back.
    await box.press('Escape');
    await box.press('Escape');
    await picker.waitFor({ timeout: 30_000 });
    expect(await picked()).toBe('third prompt');
    await page.keyboard.press('Escape');
    await picker.waitFor({ state: 'detached', timeout: 30_000 });
    expect(await box.evaluate((el) => el === document.activeElement)).toBe(true);

    // Back in the box with the list open, Esc twice gives the list the keys;
    // typing closes it.
    await box.press('Escape');
    await box.press('Escape');
    await picker.waitFor({ timeout: 30_000 });
    await box.focus();
    await box.press('Escape');
    await box.press('Escape');
    await page.waitForFunction(() => document.activeElement?.closest('[data-testid="rewind"]') !== null);
    await box.press('x');
    await picker.waitFor({ state: 'detached', timeout: 30_000 });
    expect(await box.inputValue()).toBe('x');
    await box.fill('');
    // So does a prompt recalled from the history.
    await box.press('Escape');
    await box.press('Escape');
    await picker.waitFor({ timeout: 30_000 });
    await box.press('ArrowUp');
    await picker.waitFor({ state: 'detached', timeout: 30_000 });
    expect(await box.inputValue()).toBe('third prompt');
    await box.fill('');

    // ↓ goes to older prompts and ↑ back; Enter rewinds to before the one picked.
    await box.press('Escape');
    await box.press('Escape');
    await picker.waitFor({ timeout: 30_000 });
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('ArrowDown');
    expect(await picked()).toBe('first prompt');
    await page.keyboard.press('ArrowUp');
    expect(await picked()).toBe('second prompt');
    await page.keyboard.press('Enter');
    await page.getByTestId('turn-note').filter({ hasText: 'Took the last 2 turns out' }).waitFor({ timeout: 30_000 });
    await picker.waitFor({ state: 'detached', timeout: 30_000 });
    expect(await box.inputValue()).toBe('second prompt');
    expect(await box.evaluate((el) => el === document.activeElement)).toBe(true);

    // The last prompt goes too; then Esc twice says there is none, as
    // `/rewind` does, and opens nothing.
    await box.fill('');
    await box.press('Escape');
    await box.press('Escape');
    await picker.waitFor({ timeout: 30_000 });
    await page.keyboard.press('Enter');
    await page.getByTestId('turn-note').filter({ hasText: 'Took the last turn out' }).waitFor({ timeout: 30_000 });
    expect(await box.inputValue()).toBe('first prompt');
    await box.fill('');
    await box.press('Escape');
    await box.press('Escape');
    await page.getByText('No prompt in this session to rewind to.').waitFor({ timeout: 30_000 });
    expect(await picker.count()).toBe(0);
  });
});
