// The Plan pane, as Claude Code's: a plan Plan mode proposes opens it, with
// the TUI's question; Yes switches to Auto (asking first) and sends
// "Implement the plan.".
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

describe.skipIf(!koda)('the Plan pane', () => {
  it('opens with a proposed plan, and Yes implements it in Auto', async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    const project = realpathSync(path.join(home, 'project'));
    model = await scriptedModel([
      { text: 'Here is the plan.\n\n<proposed_plan>\n1. Read the parser\n2. Fix the off-by-one\n</proposed_plan>' },
      { text: 'Implemented.' },
    ]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
      // Switching to Auto asks first: yes.
      dialog.showMessageBox = (async () => ({ response: 0, checkboxChecked: false })) as unknown as typeof dialog.showMessageBox;
    }, project);
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Plan a fix for the parser');
    await box.press('Enter');

    const pane = page.getByTestId('plan-pane');
    await pane.waitFor({ timeout: 30_000 });
    expect(await pane.textContent()).toContain('Fix the off-by-one');
    expect(await pane.textContent()).toContain('Implement this plan?');
    await pane.getByRole('button', { name: 'Yes, implement it' }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Implemented.' }).waitFor({ timeout: 30_000 });
    expect(model.bodies().at(-1)).toContain('Implement the plan.');
  });
});
