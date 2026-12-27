// Projects, against a real `koda serve` and a scripted model: one is made, a
// thread starts in it and says what it needs, and it is changed and removed;
// what is written on one's page stays its own; several are put in order.
import { mkdirSync, realpathSync } from 'node:fs';
import path from 'node:path';
import type { Page } from 'playwright-core';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { holdRequests, koda, type OpenApp, openApp, shutDown } from './app';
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

async function start(replies: Reply[]) {
  const home = scratch();
  homes.push(home);
  model = await scriptedModel(replies);
  useModel(home, model);
  const folder = path.join(home, 'weather-app');
  mkdirSync(folder);
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
  // The system's dialogs: this folder, and yes.
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    dialog.showMessageBox = (async () => ({ response: 0, checkboxChecked: false })) as unknown as typeof dialog.showMessageBox;
  }, realpathSync(folder));
  return { app, page };
}

/** Make a project in the folder the dialog gives. */
async function make(page: Page, name: string) {
  await page.getByRole('button', { name: 'New project' }).click();
  const form = page.getByTestId('project-dialog');
  await form.getByLabel('Name', { exact: true }).fill(name);
  await form.getByRole('button', { name: 'Open folder…' }).click();
  await form.getByRole('radio', { checked: true }).waitFor();
  await form.getByRole('button', { name: 'Create project' }).click();
  await page.getByTestId('project-page').getByRole('heading', { name, level: 1 }).waitFor();
}

describe.skipIf(!koda)('projects', () => {
  it('hold threads that say what they need, and are changed and removed', async () => {
    const { page } = await start([
      { tool: 'WrapUp', args: { recap: 'The plan has six steps.', ask: 'Start with the maps?', answers: ['Yes'] } },
      { text: 'Here is the plan.' },
      { text: 'The maps are **done**.' },
    ]);
    await page.getByRole('button', { name: 'New project' }).click();
    const form = page.getByTestId('project-dialog');
    await form.getByLabel('Name', { exact: true }).fill('Weather app');
    await form.getByRole('button', { name: 'Create project' }).click();
    await form.getByText('Choose the folder its threads start in.').waitFor();
    await form.getByRole('button', { name: 'Icon and color' }).click();
    await form.getByRole('button', { name: 'cloud' }).click();
    // Esc closes the choice, and leaves the form.
    await page.keyboard.press('Escape');
    await form.getByLabel('Instructions').fill('Metric units.');
    await form.getByRole('button', { name: 'Open folder…' }).click();
    await form.getByRole('radio', { checked: true }).waitFor();
    await form.getByRole('button', { name: 'Create project' }).click();

    // Its page: a thread started there opens beside it, and is told of the project.
    const project = page.getByTestId('project-page');
    await project.getByText('No threads yet.').waitFor();
    const box = project.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Plan version 2');
    await box.press('Enter');
    await page.getByTestId('agent-message').getByText('Here is the plan.').waitFor({ timeout: 30_000 });
    expect(await page.getByTestId('pane').count()).toBe(2);
    expect(await box.inputValue()).toBe('');
    expect(model!.bodies()[0]).toContain('Metric units.');

    // Its question needs the user, in the list and in the sidebar.
    const needs = project.getByTestId('group-needsYou').getByTestId('project-thread');
    await needs.getByText('Start with the maps?').waitFor();
    const side = page.getByTestId('projects');
    await side.getByText('1 thread needs you').waitFor();
    expect(await page.getByTestId('folder-group').count()).toBe(0);

    // Answered, it is idle, with its reply as the line.
    await page.getByTestId('next-step').getByRole('button', { name: /Yes/ }).click();
    const idle = project.getByTestId('group-idle').getByTestId('project-thread');
    await idle.getByText('The maps are done.').waitFor({ timeout: 30_000 });
    expect(await side.getByText('needs you').count()).toBe(0);

    // Out of the project and into it again, from the thread's menu.
    await idle.hover();
    await idle.getByRole('button', { name: 'Thread actions' }).click();
    await page.getByRole('menuitem', { name: 'Move to project' }).hover();
    await page.getByRole('menuitem', { name: 'No project' }).click();
    const row = page.getByTestId('folder-group').locator('.thread-row');
    await row.hover();
    await row.getByRole('button', { name: 'Thread actions' }).click();
    await page.getByRole('menuitem', { name: 'Move to project' }).hover();
    await page.getByRole('menuitemradio', { name: 'Weather app' }).click();
    await idle.waitFor();

    // Its settings, and removing it: the thread is listed by its folder again.
    await project.getByRole('tab', { name: 'Settings' }).click();
    await project.getByRole('button', { name: 'Edit' }).click();
    await project.getByRole('textbox', { name: 'Instructions' }).fill('Knots.');
    await project.getByRole('button', { name: 'Save' }).click();
    await project.getByText('Knots.').waitFor();
    // Closed to the other projects until the user opens it.
    const others = project.getByRole('switch', { name: 'Let other projects read this one' });
    expect(await others.getAttribute('aria-checked')).toBe('false');
    await others.click();
    await expect.poll(() => others.getAttribute('aria-checked')).toBe('true');
    await project.getByRole('textbox', { name: 'Name' }).fill('Sailing');
    await page.keyboard.press('Enter');
    await side.getByText('Sailing').waitFor();
    await project.getByRole('button', { name: 'Delete…' }).click();
    await page.getByTestId('folder-group').getByText('Plan version 2').waitFor();
    await expect.poll(() => side.locator('.thread-row').count()).toBe(0);
    await expect.poll(() => project.count()).toBe(0);
    // Back doesn't lead to it.
    await page.getByRole('button', { name: 'Back' }).click();
    expect(await project.count()).toBe(0);
    await page.getByTestId('pane').getByRole('textbox', { name: 'Prompt' }).first().waitFor();
  });

  it('keep what is written on their pages apart, and a thread that starts late', async () => {
    const { app, page } = await start([{ text: 'Started late.' }, { text: 'Left at once.' }]);
    await make(page, 'One');
    await make(page, 'Two');
    const to = (name: string) => page.getByTestId('projects').locator('button.project', { hasText: name }).click();
    const project = page.getByTestId('project-page');
    const box = project.getByRole('textbox', { name: 'Prompt' });
    const mode = project.getByRole('button', { name: 'Mode', exact: true });
    const rules = project.getByRole('textbox', { name: 'Instructions' });

    // What is typed, the mode and the instructions being written, over a look elsewhere.
    await box.fill('for two');
    await mode.click();
    await page.getByRole('menuitemradio', { name: /^Plan/ }).click();
    await project.getByRole('tab', { name: 'Settings' }).click();
    await project.getByRole('button', { name: 'Edit' }).click();
    await rules.fill('Knots.');
    await project.getByRole('tab', { name: 'Threads' }).click();
    expect(await box.inputValue()).toBe('for two');
    expect(await mode.textContent()).toContain('Plan');
    await to('One');
    await expect.poll(() => box.inputValue()).toBe('');
    await box.fill('for one');
    await to('Two');
    await expect.poll(() => box.inputValue()).toBe('for two');
    await project.getByRole('tab', { name: 'Settings' }).click();
    expect(await rules.inputValue()).toBe('Knots.');

    // One's thread is ready once Two is on screen, which stays, and it goes to work.
    await to('One');
    const starts = await holdRequests(app, 'thread/start');
    await box.press('Enter');
    await expect.poll(() => starts.waiting()).toBe(1);
    // Nothing to send a second time, on its page or back on it.
    expect(await box.inputValue()).toBe('');
    await to('Two');
    await to('One');
    expect(await box.inputValue()).toBe('');
    await to('Two');
    await starts.release();
    await page.getByTestId('projects').getByRole('img', { name: 'new since you last looked' }).waitFor({ timeout: 30_000 });
    expect(await box.inputValue()).toBe('for two');
    expect(await page.getByTestId('pane').count()).toBe(1);
    await to('One');
    await project.getByTestId('group-idle').getByText('Started late.').waitFor();
    expect(await box.inputValue()).toBe('');

    // Its prompt goes though its pane does before it has opened.
    const opens = await holdRequests(app, 'thread/resume');
    await box.fill('leave at once');
    await box.press('Enter');
    await expect.poll(() => opens.waiting()).toBe(1);
    await to('Two');
    await opens.release();
    await to('One');
    await project.getByTestId('group-idle').getByText('Left at once.').waitFor();

    // One that doesn't start is back in the box, with why, ahead of what was typed since.
    const fails = await holdRequests(app, 'thread/start');
    await box.fill('again');
    await box.press('Enter');
    await expect.poll(() => fails.waiting()).toBe(1);
    await box.fill('and more');
    await fails.fail('No room.');
    await project.getByText('No room.').waitFor();
    expect(await box.inputValue()).toMatch(/^again\s+and more$/);
  });

  it('are put in order by dragging and with the keys', async () => {
    const { page } = await start([]);
    const side = page.getByTestId('projects');
    for (const name of ['One', 'Two', 'Three']) await make(page, name);
    const row = (name: string) => side.getByRole('button', { name, exact: true });
    const order = (names: string[]) => expect.poll(() => side.locator('.thread-title').allTextContents()).toEqual(names);
    await order(['One', 'Two', 'Three']);
    // Dropped on a row's upper half, it goes before it; on the last one's lower half, last.
    await row('Three').dragTo(row('One'), { targetPosition: { x: 40, y: 4 } });
    await order(['Three', 'One', 'Two']);
    const height = (await row('Two').boundingBox())!.height;
    await row('Three').dragTo(row('Two'), { targetPosition: { x: 40, y: height - 4 } });
    await order(['One', 'Two', 'Three']);

    // Shift and an arrow take it along; an arrow alone goes on to the next.
    await row('One').focus();
    await page.keyboard.press('Shift+ArrowDown');
    await order(['Two', 'One', 'Three']);
    await page.keyboard.press('Shift+ArrowDown');
    await order(['Two', 'Three', 'One']);
    await page.keyboard.press('ArrowUp');
    await page.keyboard.press('Enter');
    await page.getByTestId('project-page').getByRole('heading', { name: 'Three' }).waitFor();
    // The server has it too.
    await page.reload();
    await order(['Two', 'Three', 'One']);
  });
});
