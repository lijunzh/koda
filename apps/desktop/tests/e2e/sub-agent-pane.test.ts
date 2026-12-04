// Background tasks lists a running blocking sub-agent, as Claude Code's
// tasks pane lists a session's sub-agents; clicking it opens the sub-agent
// pane with its own session's turn, live, a box whose text goes to the agent
// and Stop, which stops the agent alone: the turn that called it goes on.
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

describe.skipIf(!koda)('the sub-agent pane', () => {
  it('opens a running sub-agent from Background tasks, takes a message for it, and stops it', async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    const project = realpathSync(path.join(home, 'project'));
    const held = gate();
    model = await scriptedModel([
      { tool: 'InvokeAgent', args: { agent_name: 'explore', prompt: 'Look around the project.' } },
      // The sub-agent's call, held until the test is done with it.
      { text: 'never read', after: held },
      { text: 'The agent was stopped.' },
    ]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, project);
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await box.fill('Ask a sub-agent');
    await box.press('Enter');
    await expect.poll(() => model!.calls(), { timeout: 30_000 }).toBe(2);

    // Listed while it runs; a click opens it.
    await page.getByRole('button', { name: 'Side panel' }).click();
    const side = page.getByTestId('side-panel');
    await side.getByRole('button', { name: 'Open a pane' }).click();
    await page.getByRole('menu', { name: 'Open a pane' }).getByRole('menuitem', { name: /Background tasks/ }).click();
    const task = page.getByTestId('background-task').filter({ hasText: 'explore: Look around the project.' });
    await task.waitFor({ timeout: 30_000 });
    await task.getByRole('button').first().click();
    const pane = page.getByTestId('sub-agent-pane');
    await pane.waitFor({ timeout: 30_000 });
    await expect.poll(() => pane.textContent(), { timeout: 30_000 }).toContain('Running');
    // Its own turn: the prompt it was given.
    await expect.poll(() => pane.getByTestId('user-message').textContent(), { timeout: 30_000 }).toContain('Look around the project.');

    // What is typed goes to it.
    const message = pane.getByRole('textbox', { name: 'Message to the sub-agent' });
    await message.fill('Also check the README.');
    await message.press('Enter');
    await expect.poll(() => pane.textContent(), { timeout: 30_000 }).toContain('the agent reads it at its next step');

    // Stop ends the agent alone; the turn that called it goes on.
    await pane.getByRole('button', { name: 'Stop', exact: true }).click();
    held.open();
    await expect.poll(() => pane.textContent(), { timeout: 30_000 }).toContain('Finished');
    expect(await message.isDisabled()).toBe(true);
    await page.getByTestId('agent-message').filter({ hasText: 'The agent was stopped.' }).waitFor({ timeout: 30_000 });
    const lastRequest = model.bodies().at(-1) ?? '';
    expect(lastRequest).toContain('[stopped');
  });
});
