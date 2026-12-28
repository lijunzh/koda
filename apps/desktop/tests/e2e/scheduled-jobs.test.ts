// A scheduled job asked for in a thread, against a real `koda serve` and a
// scripted model: the card under the answer, and its button.
import { mkdirSync, realpathSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
import { type Model, type Reply, scriptedClaude, scriptedModel, useClaude, useModel } from './model';

let open: OpenApp | undefined;
let model: Model | undefined;
const homes: string[] = [];

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
});

const ASKED = 'Every weekday at 9, check my open pull requests';
const CREATE = {
  tool: 'ScheduleJob',
  args: {
    action: 'create',
    name: 'Check my pull requests',
    instructions: 'List the open pull requests that need an answer.',
    cron: '0 9 * * 1-5',
    request: ASKED,
  },
};

/** A new thread with its model scripted with `replies`, a Claude with a second model where `checked`, and `prompt` sent. */
async function turn(replies: Reply[], prompt: string, checked = false) {
  const home = scratch();
  homes.push(home);
  if (checked) useClaude(home, (model = await scriptedClaude(replies)));
  else useModel(home, (model = await scriptedModel(replies)));
  const project = path.join(home, 'project');
  mkdirSync(project);
  open = await openApp(home, { ANTHROPIC_API_KEY: 'test' });
  const { app, page } = open;
  await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  await page.getByRole('button', { name: 'New thread' }).click();
  const box = page.getByRole('textbox', { name: 'Prompt' });
  await box.fill(prompt);
  await box.press('Enter');
  return { page, box };
}

describe.skipIf(!koda)('a scheduled job', () => {
  it('asked for in a thread shows as a card, which takes it back', async () => {
    const { page } = await turn([CREATE, { text: 'Done. It runs in a new thread each time.' }], ASKED, true);
    const card = page.getByTestId('job-card');
    await card.waitFor({ timeout: 30_000 });
    await card.getByRole('button', { name: 'Undo' }).waitFor();
    const text = await card.textContent();
    expect(text).toContain('Check my pull requests');
    expect(text).toContain('Weekdays at 9:00 AM');
    // Before 9:00 on a weekday it runs today, and the time stands alone.
    expect(text).toMatch(/Next run: (\w+, )?9:00 AM/);
    expect(text).toContain('New thread each run · project · Auto');
    // Under the answer, and nobody was asked.
    const transcript = (await page.getByTestId('transcript').textContent()) ?? '';
    expect(transcript.indexOf('Done. It runs')).toBeLessThan(transcript.indexOf('Weekdays at 9:00 AM'));
    expect(transcript).not.toContain('ScheduleJob');
    if (process.env.KODA_SHOTS) await page.screenshot({ path: path.join(process.env.KODA_SHOTS, 'job-card.png') });

    await card.getByRole('button', { name: 'Undo' }).click();
    await card.getByText('Taken back').waitFor();
    expect(await card.getByRole('button').count()).toBe(0);
  });

  it("that nobody asked for is asked about, with what it would do", async () => {
    const watch = {
      tool: 'ScheduleJob',
      args: {
        action: 'create',
        name: 'Watch the build',
        instructions: 'Look at the last build of the release.\nSay in one line whether it passed.',
        cron: '*/10 * * * *',
        until: 'it passes',
        in_this_thread: true,
        request: 'check the build every 10 minutes',
      },
    };
    const { page } = await turn([watch, { text: 'I will tell you here.' }], 'Is the build all right?');
    const question = page.getByText('Schedule “Watch the build”: Every 10 minutes, until it passes, in this thread?');
    await question.waitFor({ timeout: 30_000 });
    if (process.env.KODA_SHOTS) await page.screenshot({ path: path.join(process.env.KODA_SHOTS, 'job-question.png') });
    await page.getByRole('button', { name: /^Yes/ }).first().click();
    const card = page.getByTestId('job-card');
    await card.getByRole('button', { name: 'Stop' }).waitFor({ timeout: 30_000 });
    expect(await card.textContent()).toContain('Comes back to this thread');
  });
});
