// Queueing a prompt while a turn runs, as Claude Code's desktop app does
// with ⌘↩ (and Codex's Tab): it waits above the box, ↑ takes it back, and
// it goes out as the next turn once the running one completes; a stopped
// turn gives it back to the box. The queue and the draft are the session's:
// they survive switching to another session and back, and the queue goes
// to its own session even while another is on screen.
import { mkdirSync, realpathSync } from 'node:fs';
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

async function start(replies: Parameters<typeof scriptedModel>[0], before?: string) {
  const home = scratch();
  homes.push(home);
  const project = path.join(home, 'project');
  mkdirSync(project);
  model = await scriptedModel(replies);
  useModel(home, model);
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  // A session that has finished, to switch to.
  if (before) {
    await page.getByRole('button', { name: 'New session' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill(before);
    await prompt.press('Enter');
    await page.getByTestId('agent-message').first().waitFor({ timeout: 30_000 });
  }
  await page.getByRole('button', { name: 'New session' }).click();
  const first = page.getByRole('textbox', { name: 'Prompt', exact: true });
  await first.fill('first');
  await first.press('Enter');
  await page.getByTestId('working').waitFor({ timeout: 30_000 });
  return page;
}

describe.skipIf(!koda)('queueing a prompt', () => {
  it('holds it with ⌘↩, takes it back with ↑, and sends it once the turn completes', async () => {
    const held = gate();
    const page = await start([{ text: 'First reply.', after: held }, { text: 'Second reply.' }]);
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    expect(await prompt.getAttribute('placeholder')).toContain('⌘↩ to queue');
    // `/compact` waits for the turn, and can be taken out of the queue.
    await prompt.pressSequentially('/compact');
    await prompt.press('Enter');
    await expect.poll(() => page.getByTestId('queued').locator('.queued-text').allTextContents()).toEqual(['/compact']);
    await page.getByRole('button', { name: 'Remove queued message' }).click();
    expect(await page.getByTestId('queued').count()).toBe(0);
    expect(await page.getByTestId('working').count()).toBe(1);
    // Esc closes the menu `/model` opened, and leaves the turn running.
    await prompt.fill('');
    await prompt.pressSequentially('/model');
    await prompt.press('Enter');
    const models = page.getByRole('menu', { name: 'Model' });
    await models.waitFor({ timeout: 30_000 });
    await prompt.press('Escape');
    await models.waitFor({ state: 'detached', timeout: 30_000 });

    await prompt.fill('second');
    await prompt.press('Meta+Enter');
    const queued = page.getByTestId('queued');
    await expect.poll(() => queued.locator('.queued-text').allTextContents()).toEqual(['second']);
    expect(await prompt.inputValue()).toBe('');

    // ↑ in the empty box takes it back to edit.
    await prompt.press('ArrowUp');
    await expect.poll(() => prompt.inputValue()).toBe('second');
    expect(await queued.count()).toBe(0);
    await prompt.press('Meta+Enter');
    await expect.poll(() => queued.locator('.queued-text').allTextContents()).toEqual(['second']);

    held.open();
    await page.getByTestId('agent-message').filter({ hasText: 'Second reply.' }).waitFor({ timeout: 30_000 });
    expect(await page.getByTestId('user-message').allTextContents()).toEqual(['first', 'second']);
    expect(await queued.count()).toBe(0);
  });

  it('queues what Enter sends during a review, which takes no messages, and sends it after', async () => {
    const first = gate();
    const held = gate();
    const page = await start([{ text: 'First reply.', after: first }, { text: 'No findings.', after: held }, { text: 'Second reply.' }]);
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    first.open();
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });
    await prompt.fill('/review look at the wording');
    await prompt.press('Enter');
    await expect.poll(() => model!.calls(), { timeout: 30_000 }).toBe(2);
    await page.getByTestId('working').waitFor({ timeout: 30_000 });
    await prompt.fill('second');
    await prompt.press('Enter');
    const queued = page.getByTestId('queued');
    await expect.poll(() => queued.locator('.queued-text').allTextContents()).toEqual(['second']);
    held.open();
    await page.getByTestId('agent-message').filter({ hasText: 'Second reply.' }).waitFor({ timeout: 30_000 });
    expect(await queued.count()).toBe(0);
  });

  it('runs a queued command after the turn, in its place, and never sends it as text', async () => {
    const held = gate();
    const page = await start([{ text: 'First reply.', after: held }, { text: 'No findings.' }, { text: 'Second reply.' }, { text: 'The summary.' }, { text: 'Third reply.' }]);
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    for (const [typed, key] of [
      ['/review look at the wording', 'Enter'],
      ['second', 'Meta+Enter'],
      ['/compact', 'Meta+Enter'],
      ['third', 'Meta+Enter'],
    ]) {
      await prompt.pressSequentially(typed);
      await prompt.press(key);
    }
    const queued = page.getByTestId('queued');
    await expect.poll(() => queued.locator('.queued-text').allTextContents()).toEqual(['/review look at the wording', 'second', '/compact', 'third']);
    // One that can't run, or would lose what follows it, says so and stays.
    for (const [typed, why] of [
      ['/vim', '/vim only works in Koda in a terminal.'],
      ['/compact now', '/compact takes no arguments.'],
      ['/archive', "/archive stops the turn and can't be queued."],
    ]) {
      await prompt.fill(typed);
      await prompt.press('Meta+Enter');
      await page.getByText(why).waitFor({ timeout: 30_000 });
      expect(await prompt.inputValue()).toBe(typed);
    }
    await prompt.fill('');
    expect(model!.calls()).toBe(1);

    held.open();
    await page.getByTestId('agent-message').filter({ hasText: 'Third reply.' }).waitFor({ timeout: 30_000 });
    expect(await queued.count()).toBe(0);
    expect(await page.getByTestId('user-message').allTextContents()).toEqual(['first', 'second', 'third']);
    const sent = model!.bodies();
    expect(sent[1]).toContain('look at the wording');
    expect(sent.join()).not.toMatch(/\/(review|compact)/);
  });

  it('gives a queued command that is refused back to the box, and goes on with the rest', async () => {
    const held = gate();
    const page = await start([{ text: 'First reply.', after: held }, { text: 'Second reply.' }]);
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    // The server takes 10,000 characters of instructions.
    const review = `/review ${'look '.repeat(2_100)}`.trim();
    for (const typed of [review, 'second']) {
      await prompt.fill(typed);
      await prompt.press('Meta+Enter');
    }
    await expect.poll(() => page.getByTestId('queued').locator('.queued-text').count()).toBe(2);
    held.open();
    await page.getByTestId('agent-message').filter({ hasText: 'Second reply.' }).waitFor({ timeout: 30_000 });
    expect(await prompt.inputValue()).toBe(review);
    expect(await page.locator('.composer .problem').count()).toBe(1);
    expect(await page.getByTestId('queued').count()).toBe(0);
  });

  it('keeps a queued command for its session’s own box when the turn ends off screen', async () => {
    const held = gate();
    const page = await start([{ text: 'Other reply.' }, { text: 'First reply.', after: held }, { text: 'No findings.' }, { text: 'Second reply.' }], 'other work');
    const listed = (name: RegExp) => page.getByRole('navigation').getByRole('button', { name });
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    for (const typed of ['/review look at the wording', 'second']) {
      await prompt.pressSequentially(typed);
      await prompt.press('Meta+Enter');
    }
    await expect.poll(() => page.getByTestId('queued').locator('.queued-text').count()).toBe(2);
    // An error left in the box doesn't hold the queue up.
    await prompt.fill('/vim');
    await prompt.press('Enter');
    await page.getByText('/vim only works in Koda in a terminal.').waitFor({ timeout: 30_000 });
    await prompt.fill('');
    await listed(/other work/).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Other reply.' }).waitFor();
    held.open();
    await expect.poll(() => listed(/first/).getByRole('img', { name: /working/i }).count(), { timeout: 30_000 }).toBe(0);
    await listed(/first/).click();
    await page.getByTestId('agent-message').filter({ hasText: 'First reply.' }).waitFor({ timeout: 30_000 });
    await page.getByTestId('agent-message').filter({ hasText: 'Second reply.' }).waitFor({ timeout: 30_000 });
    expect(model!.bodies()[2]).toContain('look at the wording');
    expect(model!.bodies()[3]).toContain('second');
    expect(model!.bodies().join()).not.toContain('/review');
    await expect.poll(() => page.getByTestId('queued').count(), { timeout: 30_000 }).toBe(0);
  });

  it('gives queued prompts back to the box when the turn is stopped', async () => {
    const held = gate();
    const page = await start([{ text: 'Never.', after: held }]);
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('later');
    await prompt.press('Meta+Enter');
    await page.getByTestId('queued').waitFor();
    await page.getByRole('button', { name: 'Stop' }).click();
    await expect.poll(() => prompt.inputValue(), { timeout: 30_000 }).toBe('later');
    expect(await page.getByTestId('queued').count()).toBe(0);
    held.open();
  });

  it('keeps the queue and the draft across a switch, and sends the queue to its session while another is on screen', async () => {
    const held = gate();
    const page = await start([{ text: 'Other reply.' }, { text: 'First reply.', after: held }, { text: 'Tests ran.' }], 'other work');
    const listed = (name: RegExp) => page.getByRole('navigation').getByRole('button', { name });
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('then run the tests');
    await prompt.press('Meta+Enter');
    const queued = page.getByTestId('queued');
    await expect.poll(() => queued.locator('.queued-text').allTextContents()).toEqual(['then run the tests']);
    await prompt.fill('a draft not sent');

    // Away and back while the turn runs: both are still there.
    await listed(/other work/).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Other reply.' }).waitFor();
    await expect.poll(() => prompt.inputValue()).toBe('');
    expect(await queued.count()).toBe(0);
    await listed(/first/).click();
    await page.getByTestId('working').waitFor({ timeout: 30_000 });
    await expect.poll(() => queued.locator('.queued-text').allTextContents()).toEqual(['then run the tests']);
    expect(await prompt.inputValue()).toBe('a draft not sent');

    // Away again, and the turn completes: the queued prompt goes, to its own session.
    await listed(/other work/).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Other reply.' }).waitFor();
    held.open();
    await expect.poll(() => model!.calls(), { timeout: 30_000 }).toBe(3);
    expect(model!.bodies()[2]).toContain('then run the tests');
    expect(model!.bodies()[2]).toContain('First reply.');
    expect(await page.getByTestId('user-message').allTextContents()).toEqual(['other work']);
    await listed(/first/).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Tests ran.' }).waitFor({ timeout: 30_000 });
    expect(await page.getByTestId('user-message').allTextContents()).toEqual(['first', 'then run the tests']);
    expect(await queued.count()).toBe(0);
    expect(await prompt.inputValue()).toBe('a draft not sent');
  });
});
