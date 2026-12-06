// What Koda waits on you for, answered in the window, against a real
// `koda serve` and a scripted model: an approval (yes, and no with what to
// do instead) and the model's question.
import { existsSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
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

/** A new session in a project with `notes.txt`, its model scripted with `replies`, and `prompt` sent. */
async function turn(replies: Reply[], prompt: string) {
  const home = scratch();
  homes.push(home);
  model = await scriptedModel(replies);
  useModel(home, model);
  const project = path.join(home, 'project');
  mkdirSync(project);
  writeFileSync(path.join(project, 'notes.txt'), 'keep me\n');
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  await page.getByRole('button', { name: 'New session' }).click();
  const box = page.getByRole('textbox', { name: 'Prompt' });
  await box.fill(prompt);
  await box.press('Enter');
  return { page, notes: path.join(project, 'notes.txt') };
}

describe.skipIf(!koda)('requests', () => {
  it('asks before a forced rm, says so everywhere, and runs it on Yes', async () => {
    const { page, notes } = await turn([{ tool: 'Bash', args: { command: 'rm -f notes.txt' } }, { text: 'Removed it.' }], 'Remove the notes');
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    expect(await card.textContent()).toContain('rm -f notes.txt');
    expect(await page.getByTestId('working').textContent()).toContain('Waiting for your approval');
    // The list's mark comes with the server's notice of the session's status, on its own.
    await expect.poll(() => page.getByRole('navigation').textContent(), { timeout: 30_000 }).toContain('needs you');
    expect(existsSync(notes)).toBe(true);

    await card.getByRole('button', { name: 'Yes', exact: true }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Removed it.' }).waitFor({ timeout: 30_000 });
    expect(existsSync(notes)).toBe(false);
    expect(await page.getByTestId('request').count()).toBe(0);
  });

  it('shows a waiting approval again after the connection drops, and the pane goes on', async () => {
    const { page, notes } = await turn([{ tool: 'Bash', args: { command: 'rm -f notes.txt' } }, { text: 'Removed it.' }], 'Remove the notes');
    await page.getByTestId('request').waitFor({ timeout: 30_000 });
    // The connection drops; the server, and the session's turn waiting on
    // the approval, go on.
    await open!.app.evaluate(() => {
      const g = globalThis as unknown as {
        states: string[];
        kodaTestConnection: { on(event: string, f: (status: { state: string }) => void): void; client?: { close(): void } };
      };
      g.states = [];
      g.kodaTestConnection.on('status', (status) => g.states.push(status.state));
      g.kodaTestConnection.client?.close();
    });
    await expect
      .poll(() => open!.app.evaluate(() => (globalThis as unknown as { states: string[] }).states.join(' ')), { timeout: 30_000 })
      .toMatch(/reconnecting.* connected$/);
    // The pane joined its session again: the approval is back, and answering
    // it lets the turn finish in view.
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    expect(await card.textContent()).toContain('rm -f notes.txt');
    await card.getByRole('button', { name: 'Yes', exact: true }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Removed it.' }).waitFor({ timeout: 30_000 });
    expect(existsSync(notes)).toBe(false);
  });

  it("saves a network host for good with Yes, and don't ask again", async () => {
    // `.example` never resolves: the proxy asks, and once allowed the
    // connection fails without leaving the machine.
    const { page, notes } = await turn(
      [{ tool: 'Bash', args: { command: 'curl -sS https://saved.example/ || true' } }, { text: 'Fetched.' }],
      'Fetch it',
    );
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    expect(await card.textContent()).toContain('saved.example');
    await card.getByRole('button', { name: "Yes, and don't ask again for saved.example" }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Fetched.' }).waitFor({ timeout: 30_000 });
    expect(await page.getByTestId('request').count()).toBe(0);
    const config = path.join(path.dirname(path.dirname(notes)), 'koda', 'config.toml');
    expect(readFileSync(config, 'utf8')).toMatch(/"saved\.example" = "allow"/);
  });

  it('refuses with what to do instead, which reaches the model', async () => {
    const { page, notes } = await turn([{ tool: 'Bash', args: { command: 'rm -f notes.txt' } }, { text: 'Understood.' }], 'Remove the notes');
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    await card.getByRole('button', { name: /tell Koda what to do instead/ }).click();
    await card.getByRole('textbox', { name: 'What Koda should do instead' }).fill('Move it to old/ instead');
    await card.getByRole('button', { name: 'Send' }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Understood.' }).waitFor({ timeout: 30_000 });
    expect(existsSync(notes)).toBe(true);
    expect(model!.bodies().at(-1)).toContain('Move it to old/ instead');
  });

  it("answers the model's question with a choice", async () => {
    const { page } = await turn(
      [{ tool: 'AskUser', args: { question: 'Which color?', options: ['red (Recommended)', 'blue'] } }, { text: 'Blue it is.' }],
      'Paint it',
    );
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    expect(await card.textContent()).toContain('Which color?');
    expect(await page.getByTestId('working').textContent()).toContain('Waiting for your answer');
    // A choice per row, as Claude Code asks, the recommended one picked to start with.
    expect(await card.textContent()).toContain('Needs your input');
    expect(await card.getByRole('radio', { name: 'red (Recommended)' }).getAttribute('aria-checked')).toBe('true');
    await card.getByRole('radio', { name: 'blue' }).click();
    expect(await card.getByRole('radio', { name: 'red (Recommended)' }).getAttribute('aria-checked')).toBe('false');
    await card.getByRole('button', { name: /Submit/ }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Blue it is.' }).waitFor({ timeout: 30_000 });
    expect(model!.bodies().at(-1)).toContain('blue');
  });

  it('takes the recommended choice with Cmd+Enter', async () => {
    const { page } = await turn(
      [{ tool: 'AskUser', args: { question: 'Which color?', options: ['red (Recommended)', 'blue'] } }, { text: 'Red it is.' }],
      'Paint it',
    );
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    await page.keyboard.press('Meta+Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Red it is.' }).waitFor({ timeout: 30_000 });
    expect(model!.bodies().at(-1)).toContain('red (Recommended)');
  });
});
