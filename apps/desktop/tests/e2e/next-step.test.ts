// The next-step box under a turn, as Claude Code's desktop app draws it,
// against a real `koda serve` and a scripted model: the model's `WrapUp`
// call, a button that sends its answer, Cmd+Enter for the recommended one,
// and the close button.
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

const WRAP_UP = {
  tool: 'WrapUp',
  args: { recap: 'The greeting is fixed and tested.', ask: 'Commit it?', answers: ['Yes, commit', 'Not yet'] },
};

/** A new session with its model scripted with `replies`, and `prompt` sent. */
async function turn(replies: Reply[], prompt: string) {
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
  const box = page.getByRole('textbox', { name: 'Prompt' });
  await box.fill(prompt);
  await box.press('Enter');
  return { page, box };
}

describe.skipIf(!koda)('the next-step box', () => {
  it('shows the recap and question under the answer; a button sends its words', async () => {
    const { page } = await turn([WRAP_UP, { text: 'Fixed the greeting.' }, { text: 'Leaving it uncommitted.' }], 'Fix the greeting');
    const step = page.getByTestId('next-step');
    await step.waitFor({ timeout: 30_000 });
    expect(await step.textContent()).toContain('The greeting is fixed and tested.');
    expect(await step.textContent()).toContain('Commit it?');
    // Under the turn's answer, and the call isn't a row of work.
    await page.getByTestId('agent-message').filter({ hasText: 'Fixed the greeting.' }).waitFor();
    expect(await page.getByTestId('transcript').textContent()).not.toContain('WrapUp');
    // The recommended answer is first and the primary button.
    const buttons = step.getByRole('button').filter({ hasNotText: /^$/ });
    expect(await step.getByRole('button', { name: /Yes, commit/ }).getAttribute('class')).toContain('primary');
    expect(await buttons.allTextContents()).toEqual(['Yes, commit ⌘↵', 'Not yet']);

    await step.getByRole('button', { name: 'Not yet' }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Leaving it uncommitted.' }).waitFor({ timeout: 30_000 });
    expect(model!.bodies().at(-1)).toContain('Not yet');
    // The next turn asked nothing: no box.
    expect(await page.getByTestId('next-step').count()).toBe(0);
  });

  it('takes the recommended answer with Cmd+Enter from an empty prompt box', async () => {
    const { page, box } = await turn([WRAP_UP, { text: 'Fixed the greeting.' }, { text: 'Committed.' }], 'Fix the greeting');
    await page.getByTestId('next-step').waitFor({ timeout: 30_000 });
    await box.focus();
    await page.keyboard.press('Meta+Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Committed.' }).waitFor({ timeout: 30_000 });
    expect(model!.bodies().at(-1)).toContain('Yes, commit');
  });

  it('closes', async () => {
    const { page } = await turn([WRAP_UP, { text: 'Fixed the greeting.' }], 'Fix the greeting');
    const step = page.getByTestId('next-step');
    await step.waitFor({ timeout: 30_000 });
    await step.getByRole('button', { name: 'Close' }).click();
    expect(await page.getByTestId('next-step').count()).toBe(0);
  });
});
