// Claude Code's prompt suggestions: after Koda replies, the next prompt
// shows as gray text in the empty box; Tab takes it, Enter alone doesn't
// send it; Settings turns them off in Koda's config.
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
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

describe.skipIf(!koda)('prompt suggestions', () => {
  it('offers the next prompt after a reply, and Settings turns them off', async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    const project = realpathSync(path.join(home, 'project'));
    // The reply, then the suggestion's answer.
    model = await scriptedModel([{ text: 'Fixed the bug.' }, { text: '"Run the tests"' }]);
    useModel(home, model);
    const config = path.join(home, 'koda', 'config.toml');
    writeFileSync(config, readFileSync(config, 'utf8').replace('prompt_suggestions = false\n', ''));
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, project);
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await box.fill('Fix the bug');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Fixed the bug.' }).waitFor({ timeout: 30_000 });

    // Gray text in the empty box.
    await expect.poll(() => box.getAttribute('placeholder'), { timeout: 30_000 }).toBe('Run the tests');
    // Enter alone doesn't send it.
    await box.press('Enter');
    await page.waitForTimeout(300);
    expect(await page.getByTestId('user-message').count()).toBe(1);
    // Typing hides it; an empty box shows it again.
    await box.fill('x');
    expect(await box.getAttribute('data-suggestion')).toBeNull();
    await box.fill('');
    expect(await box.getAttribute('data-suggestion')).toBe('Run the tests');
    // Tab puts it in the box, to edit or send.
    await box.press('Tab');
    expect(await box.inputValue()).toBe('Run the tests');
    expect(await box.evaluate((el) => el === document.activeElement)).toBe(true);
    // The suggestion's request was the turn's, the question after it.
    const bodies = model.bodies();
    expect(bodies).toHaveLength(2);
    expect(bodies[1]).toContain('[Prompt suggestion]');

    // Settings > Conversation: off, in Koda's config.
    await page.getByRole('button', { name: 'Settings' }).click();
    const settings = page.getByTestId('settings');
    await settings.getByRole('button', { name: 'Conversation' }).click();
    const toggle = settings.getByRole('switch', { name: 'Prompt suggestions' });
    await expect.poll(() => toggle.getAttribute('aria-checked')).toBe('true');
    await toggle.click();
    await expect.poll(() => toggle.getAttribute('aria-checked')).toBe('false');
    expect(readFileSync(config, 'utf8')).toMatch(/^prompt_suggestions = false$/m);
    await toggle.click();
    await expect.poll(() => toggle.getAttribute('aria-checked')).toBe('true');
    expect(readFileSync(config, 'utf8')).not.toContain('prompt_suggestions');
  });
});
