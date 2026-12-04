// `/review` in the app, as Claude Code's Code review: against a real
// `koda serve`, the reviewer's findings come back as a Code review card
// grouped by file; Walk through in changes shows each at its line, where
// Dismiss moves on and Fix this one asks Koda to fix it.
import { execFileSync } from 'node:child_process';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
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

describe.skipIf(!koda)('/review', () => {
  it('shows the findings as a Code review card, walks through them in Changes, and asks Koda to fix one', async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    const project = realpathSync(path.join(home, 'project'));
    const git = (...args: string[]) =>
      execFileSync('git', ['-c', 'user.name=Test', '-c', 'user.email=test@example.com', ...args], { cwd: project });
    git('init', '-q', '-b', 'main');
    const file = path.join(project, 'count.txt');
    writeFileSync(file, 'one\ntwo\nthree\n');
    git('add', '.');
    git('commit', '-q', '-m', 'Count');
    // A changed line far wider than the pane: a finding's note still wraps within it.
    writeFileSync(file, `one\ntwo\nthree\nfour ${'and a very long line '.repeat(40)}\nfive\n`);
    const review = {
      findings: [
        {
          title: '[P1] Four is wrong',
          // A long path with nothing to break it at, as a real finding names one.
          body: 'It should be 4, as `apps/desktop/src/main/attachments-and-their-thumbnails.ts:136` says.',
          confidence_score: 0.9,
          priority: 1,
          code_location: { absolute_file_path: file, line_range: { start: 4, end: 4 } },
        },
        {
          title: '[P2] Five too',
          body: 'And 5.',
          confidence_score: 0.8,
          priority: 2,
          code_location: { absolute_file_path: file, line_range: { start: 5, end: 5 } },
        },
      ],
      overall_correctness: 'patch is incorrect',
      overall_explanation: 'The new lines are words.',
      overall_confidence_score: 0.8,
    };
    model = await scriptedModel([{ text: 'Hi.' }, { text: JSON.stringify(review) }, { text: 'Fixed it.' }]);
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
    await box.fill('Hello');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hi.' }).waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });

    // `/review` alone reviews the working tree's changes.
    await box.fill('/review');
    await box.press('Escape');
    await box.press('Enter');
    const card = page.getByTestId('review-card');
    await card.waitFor({ timeout: 30_000 });
    expect(await card.textContent()).toContain('Code review · current changes');
    expect(await card.textContent()).toContain('The new lines are words.');
    expect(await card.textContent()).toContain('count.txt');
    expect(await card.getByTestId('review-finding').count()).toBe(2);
    // The card stands for the reply that repeats it.
    expect(await page.getByTestId('agent-message').filter({ hasText: 'Four is wrong' }).count()).toBe(0);

    // Walk through: each finding at its line in Changes, one at a time.
    await card.getByRole('button', { name: 'Walk through in changes' }).click();
    const walk = page.getByTestId('review-walk');
    await expect.poll(() => walk.textContent(), { timeout: 30_000 }).toContain('Finding 1 of 2');
    const atLine = page.getByTestId('review-finding-at-line');
    await expect.poll(() => atLine.count(), { timeout: 30_000 }).toBe(2);
    const pane = (await page.locator('.review-files').boundingBox())!;
    const note = (await atLine.first().boundingBox())!;
    expect(note.x + note.width).toBeLessThanOrEqual(pane.x + pane.width + 1);
    await atLine.filter({ hasText: 'Four is wrong' }).getByRole('button', { name: 'Dismiss' }).click();
    await expect.poll(() => walk.textContent()).toContain('Finding 2 of 2');
    await expect.poll(() => card.textContent()).toContain('Dismissed');

    // Fix this one asks Koda to fix it, in the user's words.
    await atLine.filter({ hasText: 'Five too' }).getByRole('button', { name: 'Fix this one' }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Fixed it.' }).waitFor({ timeout: 30_000 });
    const asked = model.bodies().at(-1) ?? '';
    expect(asked).toContain('Fix this finding from the code review');
    expect(asked).toContain('[P2] Five too');
  });
});
