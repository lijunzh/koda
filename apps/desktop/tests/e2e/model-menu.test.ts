// The model menu under the prompt box, on the new-session screen: Claude
// models by name, efforts in words, the recommended one tagged and Max
// marked as costly; and what a pick saves. The list is made up and there is
// no key, so nothing asks Anthropic.
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { answerRequests, koda, type OpenApp, openApp, shutDown } from './app';

let open: OpenApp | undefined;
const homes: string[] = [];

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
});

const LEVELS = ['low', 'medium', 'high', 'xhigh', 'max'];

describe.skipIf(!koda)('the model menu', () => {
  it('names Claude models and efforts as Claude Code does', async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'koda'));
    const config = path.join(home, 'koda', 'config.toml');
    writeFileSync(config, 'model_provider = "anthropic"\nmodel = "claude-haiku"\n');
    open = await openApp(home, { ANTHROPIC_API_KEY: '' });
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await answerRequests(app, 'model/list', {
      data: [
        {
          id: 'claude-opus-5-6',
          alias: 'claude-opus',
          displayName: 'Claude Opus 5.6',
          supportedReasoningEfforts: LEVELS,
          defaultReasoningEffort: 'medium',
        },
        // One Koda has no default for.
        { id: 'claude-opus-9', displayName: 'Claude Opus 9', supportedReasoningEfforts: LEVELS },
      ],
    });
    // The screen asks for the list as it opens.
    await page.reload();
    const button = page.getByRole('button', { name: 'Model', exact: true });
    await button.waitFor({ timeout: 30_000 });
    await button.click();
    await page.getByRole('menuitemradio', { name: 'Opus 5.6' }).click();
    // The default effort shows beside it, in words.
    await expect.poll(() => button.textContent()).toBe('Opus 5.6 Medium');
    // What is saved is the alias, which follows the newest Opus.
    const saved = () => readFileSync(config, 'utf8');
    await expect.poll(saved).toContain('model = "claude-opus"');

    await button.click();
    // The model in use shows its check in place of its number key.
    const entry = (name: string) => page.getByRole('menuitemradio', { name });
    expect(await entry('Opus 5.6').textContent()).toBe('Opus 5.6✓');
    expect(await entry('Opus 9').textContent()).toMatch(/^Opus 9\d$/);
    const shot = process.env.KODA_SHOTS;
    if (shot) await page.screenshot({ path: path.join(shot, 'models.png') });
    await page.getByRole('menuitem', { name: /^Effort/ }).click();
    const levels = page.getByRole('menu', { name: 'Effort' }).getByRole('menuitemradio');
    expect((await levels.allTextContents()).map((t) => t.replace('✓', ''))).toEqual([
      'Low',
      'Medium Recommended',
      'High',
      'Extra',
      'Max Uses the most tokens',
    ]);
    if (shot) await page.screenshot({ path: path.join(shot, 'effort.png') });
    await levels.nth(3).click();
    await expect.poll(() => button.textContent()).toBe('Opus 5.6 Extra');
    await expect.poll(saved).toContain('model_reasoning_effort = "xhigh"');
    // The next new session shows the saved effort, which it will run at.
    await page.reload();
    await expect.poll(() => button.textContent(), { timeout: 30_000 }).toBe('Opus 5.6 Extra');

    // No default known: none is shown or recommended.
    await button.click();
    await page.getByRole('menuitemradio', { name: 'Opus 9' }).click();
    await expect.poll(() => button.textContent()).toBe('Opus 9');
    await button.click();
    await page.getByRole('menuitem', { name: /^Effort/ }).click();
    expect(await page.getByText('Recommended').count()).toBe(0);

    // One released while the window is open is there the next time the menu is opened.
    await page.keyboard.press('Escape');
    await answerRequests(app, 'model/list', {
      data: [{ id: 'claude-opus-10', alias: 'claude-opus', displayName: 'Claude Opus 10', supportedReasoningEfforts: LEVELS }],
    });
    await button.click();
    await page.getByRole('menuitemradio', { name: 'Opus 10' }).click();
    await expect.poll(() => button.textContent()).toBe('Opus 10');
    await expect.poll(saved).toContain('model = "claude-opus"');
  });
});
