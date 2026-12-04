// The Worktree toggle under a new session's prompt, as Claude Code's: in a
// git repository, the session works in a checkout of its own (Koda's, in
// its worktrees folder), the project's files untouched. Archiving it
// removes the checkout; one with uncommitted changes asks first ("Archive
// anyway").
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, realpathSync, writeFileSync } from 'node:fs';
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

/** The checkouts in Koda's worktrees folder under `home`. */
function checkouts(home: string): string[] {
  const root = path.join(home, 'koda', 'worktrees');
  if (!existsSync(root)) return [];
  return readdirSync(root, { withFileTypes: true })
    .filter((bucket) => bucket.isDirectory())
    .flatMap((bucket) => readdirSync(path.join(root, bucket.name)).map((name) => path.join(root, bucket.name, name)));
}

describe.skipIf(!koda)('worktrees', () => {
  it('starts a session in a worktree of its own, and asks before archiving away its changes', async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    const project = realpathSync(path.join(home, 'project'));
    const git = (...args: string[]) => execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd: project });
    git('init', '-q', '-b', 'main');
    writeFileSync(path.join(project, 'a.txt'), 'one\n');
    git('add', '.');
    git('commit', '-q', '-m', 'first');
    model = await scriptedModel([{ text: 'Hi.' }]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, project);
    await page.getByRole('button', { name: 'New session' }).click();
    // The folder is picked first; in a repository, the toggle shows, off.
    await page.getByRole('button', { name: 'Folder' }).click();
    await page.getByRole('menuitem', { name: 'Open folder…' }).click();
    const toggle = page.getByRole('button', { name: 'Worktree' });
    await toggle.waitFor({ timeout: 30_000 });
    expect(await toggle.getAttribute('aria-pressed')).toBe('false');
    await toggle.click();
    expect(await toggle.getAttribute('aria-pressed')).toBe('true');
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Hello');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hi.' }).waitFor({ timeout: 30_000 });

    // It works in a checkout of its own.
    const [checkout] = checkouts(home);
    expect(checkout).toBeTruthy();
    expect(path.basename(checkout)).toBe('project');
    writeFileSync(path.join(checkout, 'a.txt'), 'changed\n');

    // Archiving asks first, in a system dialog; Archive anyway removes it.
    const asked = await app.evaluate(({ dialog }) => {
      const g = globalThis as unknown as { asked: string[] };
      g.asked = [];
      dialog.showMessageBox = (async (_win: unknown, options: { message: string }) => {
        g.asked.push(options.message);
        return { response: 0, checkboxChecked: false };
      }) as unknown as typeof dialog.showMessageBox;
    });
    void asked;
    await page.getByRole('button', { name: 'Session menu' }).click();
    await page.getByRole('menuitem', { name: 'Archive' }).click();
    await expect.poll(() => existsSync(checkout), { timeout: 30_000 }).toBe(false);
    const messages = await app.evaluate(() => (globalThis as unknown as { asked: string[] }).asked);
    expect(messages).toEqual([expect.stringContaining('anyway')]);
    // The project's own files are as they were.
    expect(execFileSync('git', ['status', '--porcelain'], { cwd: project }).toString()).toBe('');
  });
});
