// A sub-agent's run against a real `koda serve`: its turn is its own
// session's, as a Codex child thread's is, and the app shows its calls under
// the call that started it, summed up when it ends, as Claude Code's app.
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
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

describe.skipIf(!koda)('sub-agents', () => {
  it("shows a sub-agent's calls, from its own session, under its call", async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    const project = realpathSync(path.join(home, 'project'));
    writeFileSync(path.join(project, 'notes.txt'), '42\n');
    model = await scriptedModel([
      { tool: 'InvokeAgent', args: { agent_name: 'explore', prompt: 'What does notes.txt say?' } },
      // The sub-agent.
      { tool: 'Read', args: { file_path: path.join(project, 'notes.txt') } },
      { text: 'It says 42.' },
      // The session again.
      { text: 'The notes say 42.' },
    ]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, project);
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.waitFor({ timeout: 30_000 });
    await box.fill('Ask a sub-agent about the notes');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'The notes say 42.' }).waitFor({ timeout: 30_000 });
    // Its reply is the sub-agent's session's, not this conversation's.
    expect(await page.getByTestId('agent-message').filter({ hasText: 'It says 42.' }).count()).toBe(0);

    // Verbose shows each call: the agent's, with its one call summed up.
    await page.keyboard.press('Control+o');
    await page.keyboard.press('Control+o');
    const agent = page.getByTestId('tool-call').filter({ hasText: 'explore' });
    await expect.poll(() => agent.textContent(), { timeout: 30_000 }).toContain('Done (1 tool use');
  });

  it('sums up one stopped with the turn as stopped', async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    const project = realpathSync(path.join(home, 'project'));
    writeFileSync(path.join(project, 'notes.txt'), '42\n');
    const never = gate();
    model = await scriptedModel([
      { tool: 'InvokeAgent', args: { agent_name: 'explore', prompt: 'What does notes.txt say?' } },
      { tool: 'Read', args: { file_path: path.join(project, 'notes.txt') } },
      { text: 'Never said.', after: never },
    ]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByTestId('new-session').waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, project);
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Ask a sub-agent about the notes');
    await box.press('Enter');
    // The sub-agent has read the file and waits for the model.
    await expect.poll(() => model!.calls(), { timeout: 30_000 }).toBe(3);
    await page.getByTestId('session-view').getByRole('textbox', { name: 'Prompt' }).press('Escape');
    await page.getByTestId('turn-note').filter({ hasText: 'Stopped' }).waitFor({ timeout: 30_000 });
    never.open();
    await page.keyboard.press('Control+o');
    await page.keyboard.press('Control+o');
    const agent = page.getByTestId('tool-call').filter({ hasText: 'explore' });
    await expect.poll(() => agent.textContent(), { timeout: 30_000 }).toContain('Stopped (1 tool use');
  });
});
