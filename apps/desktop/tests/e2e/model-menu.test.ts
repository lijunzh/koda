// The model menu under the prompt box, on the new-session screen: Claude
// models by name, efforts in words, the recommended one tagged and Max
// marked as costly. The list is made up, so nothing asks Anthropic.
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { answerRequests, koda, type OpenApp, openApp, shutDown } from './app';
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

const LEVELS = ['low', 'medium', 'high', 'xhigh', 'max'];

describe.skipIf(!koda)('the model menu', () => {
  it('names Claude models and efforts as Claude Code does', async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([]);
    useModel(home, model);
    open = await openApp(home);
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

    await button.click();
    const shot = process.env.KODA_SHOTS;
    if (shot) await page.screenshot({ path: path.join(shot, 'models.png') });
    await page.getByRole('menuitem', { name: /^Effort/ }).click();
    const levels = page.getByRole('menu', { name: 'Effort' }).getByRole('menuitemradio');
    expect((await levels.allTextContents()).map((t) => t.replace('✓', ''))).toEqual([
      'Low',
      'MediumRecommended',
      'High',
      'Extra',
      'MaxUses the most tokens',
    ]);
    if (shot) await page.screenshot({ path: path.join(shot, 'effort.png') });
    await levels.nth(3).click();
    await expect.poll(() => button.textContent()).toBe('Opus 5.6 Extra');

    // No default known: none is shown or recommended.
    await button.click();
    await page.getByRole('menuitemradio', { name: 'Opus 9' }).click();
    await expect.poll(() => button.textContent()).toBe('Opus 9');
    await button.click();
    await page.getByRole('menuitem', { name: /^Effort/ }).click();
    expect(await page.getByText('Recommended').count()).toBe(0);
  });
});
