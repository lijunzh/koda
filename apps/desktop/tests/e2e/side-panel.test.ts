// The side panel as Claude Code's desktop app has it: a "+" listing every
// pane in Claude's groups, Background tasks with Running and Finished
// groups (a failed one says so in red) and a trash that clears the
// finished, Expand that gives the panel the session's width, and Hide.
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

describe.skipIf(!koda)('the side panel', () => {
  it("lists its panes in Claude's groups, keeps finished tasks, expands and hides", async () => {
    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(project);
    model = await scriptedModel([
      { tool: 'Bash', args: { command: 'sleep 1; exit 3', background: true } },
      { text: 'Started it in the background.' },
      // The model is told when it exits.
      { text: 'It failed.' },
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
    await prompt.fill('Run it in the background');
    await prompt.press('Enter');
    const started = page.getByTestId('agent-message').filter({ hasText: 'Started it' });
    const asked = page.getByTestId('request');
    await expect.poll(async () => (await started.count()) + (await asked.count()), { timeout: 30_000 }).toBeGreaterThan(0);
    if (await asked.count()) await asked.getByRole('button', { name: 'Yes', exact: true }).click();
    await started.waitFor({ timeout: 30_000 });

    // The "+" lists every pane, Changes apart from the side chat and Background tasks.
    await page.getByRole('button', { name: 'Side panel' }).click();
    const side = page.getByTestId('side-panel');
    await side.getByRole('button', { name: 'Open a pane' }).click();
    const menu = page.getByRole('menu', { name: 'Open a pane' });
    // Background tasks is offered: a task ran. Plan isn't: there's no plan yet, as in Claude.
    expect(await menu.getByRole('menuitem').allTextContents()).toEqual(['Changes⇧⌘D', 'Browser⇧⌘B', 'Files⇧⌘F', 'Terminal⌘J', 'Side chat⌘;', 'Background tasks']);
    expect(await menu.locator('hr').count()).toBe(1);
    await menu.getByRole('menuitem', { name: /Background tasks/ }).click();

    // The command finishes while the app watches; it failed, and says so.
    const pane = page.getByTestId('background-pane');
    await pane.getByText('Finished 1').waitFor({ timeout: 30_000 });
    const task = pane.getByTestId('background-task');
    // Its exit comes with the turn that tells the model, which can trail the list.
    await expect.poll(() => task.locator('.task-time').textContent(), { timeout: 30_000 }).toBe('Failed');
    expect(await task.locator('.task-time').getAttribute('class')).toContain('failed');
    await task.getByRole('button', { name: /sleep 1; exit 3/ }).click();
    expect(await task.locator('.task-box code').first().textContent()).toBe('sleep 1; exit 3');
    await task.getByText('It printed nothing.').waitFor();

    // The trash clears what finished.
    await side.getByRole('button', { name: 'Clear finished tasks' }).click();
    await pane.waitFor({ state: 'detached' });
    await side.getByText('Nothing is running in the background.').waitFor();

    // Expand gives the panel the session's width; Collapse gives it back.
    const conversation = page.locator('.conversation-column');
    await side.getByRole('button', { name: 'Expand side panel' }).click();
    await expect.poll(() => conversation.isVisible()).toBe(false);
    await side.getByRole('button', { name: 'Collapse side panel' }).click();
    await expect.poll(() => conversation.isVisible()).toBe(true);

    // Hide puts the panel out of sight; its panes are kept for when it shows again.
    await side.getByRole('button', { name: 'Hide side panel' }).click();
    await expect.poll(() => side.isVisible()).toBe(false);
  });
});
