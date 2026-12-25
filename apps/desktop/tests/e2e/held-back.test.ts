// A command the second model held back in Auto: a card nothing waits for, which
// allows it once, leaves it, or takes what to do instead.
import { existsSync, mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
import { claudeThatHoldsBack, type Model } from './model';

let open: OpenApp | undefined;
let model: Model | undefined;
const homes: string[] = [];

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
});

describe.skipIf(!koda)('a held-back command', () => {
  it('is left, answered in words, or allowed once', async () => {
    const home = scratch();
    homes.push(home);
    model = await claudeThatHoldsBack();
    mkdirSync(path.join(home, 'koda'), { recursive: true });
    writeFileSync(
      path.join(home, 'koda', 'config.toml'),
      `model_provider = "anthropic"\nmodel = "claude-opus-5-6"\nprompt_suggestions = false\n\n[model_providers.anthropic]\nbase_url = "${model.url}"\n`,
    );
    const project = path.join(home, 'project');
    mkdirSync(project);
    const made = path.join(project, 'made.txt');
    open = await openApp(home, { ANTHROPIC_API_KEY: 'test' });
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt' });
    const card = page.getByTestId('held-back');
    const send = async (text: string) => {
      await box.fill(text);
      await box.press('Enter');
    };

    // It says why, and the turn has gone on without it.
    await send('Have a look');
    await card.waitFor({ timeout: 30_000 });
    expect(await card.textContent()).toContain('Make the file?');
    expect(await card.textContent()).toContain('Held back by the second model: you asked for a look only');
    expect(await card.textContent()).toContain('Changes made.txt');
    await page.getByTestId('agent-message').filter({ hasText: 'Done.' }).waitFor({ timeout: 30_000 });
    expect(existsSync(made)).toBe(false);
    if (process.env.HELD_BACK_SHOT) await page.screenshot({ path: process.env.HELD_BACK_SHOT });

    // Esc leaves it.
    await box.press('Escape');
    await expect.poll(() => card.count(), { timeout: 30_000 }).toBe(0);

    // What to do instead is a prompt of theirs.
    await send('Again');
    await card.waitFor({ timeout: 30_000 });
    const words = card.getByRole('textbox', { name: 'What Koda should do instead' });
    await words.fill('Only tell me about it');
    await words.press('Enter');
    await expect.poll(() => model!.bodies().some((body) => body.includes('Only tell me about it')), { timeout: 30_000 }).toBe(true);

    // Allowed, the very command runs.
    const allow = card.getByRole('button', { name: /Allow once/ });
    await allow.waitFor({ timeout: 30_000 });
    expect(existsSync(made)).toBe(false);
    await allow.click();
    await expect.poll(() => existsSync(made), { timeout: 30_000 }).toBe(true);
    await expect.poll(() => card.count(), { timeout: 30_000 }).toBe(0);
  });
});
