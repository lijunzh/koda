// What the user wrote stays theirs: a new thread's folder while another
// thread works, comments a stopped turn never read, edits auto save is off
// for, and a draft over a restart of the app.
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { closeApp, koda, type OpenApp, openApp, shutDown } from './app';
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

/** Folder `name` under `home`, a repository with a change in `a.txt`. */
function repository(home: string, name: string): string {
  mkdirSync(path.join(home, name));
  const folder = realpathSync(path.join(home, name));
  const git = (...args: string[]) => execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd: folder });
  writeFileSync(path.join(folder, 'a.txt'), 'one\n');
  writeFileSync(path.join(folder, 'b.txt'), 'other\n');
  git('init', '-q');
  git('add', '.');
  git('commit', '-q', '-m', 'first');
  writeFileSync(path.join(folder, 'a.txt'), 'two\n');
  return folder;
}

const pick = ({ app }: OpenApp, folder: string) =>
  app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, folder);

describe.skipIf(!koda)('what was written', () => {
  it('stays: the folder under a new prompt, comments a stopped turn never read, edits not saved, a draft over a restart', async () => {
    const home = scratch();
    homes.push(home);
    const [alpha, beta] = [repository(home, 'alpha'), repository(home, 'beta')];
    const [first, second] = [gate(), gate()];
    model = await scriptedModel([{ text: 'Alpha done.', after: first }, { text: 'Beta done.' }, { text: 'Never read.', after: second }]);
    useModel(home, model);
    open = await openApp(home);
    let page = open.page;
    const prompt = () => page.getByRole('textbox', { name: 'Prompt', exact: true });
    await page.getByTestId('new-thread').waitFor({ timeout: 30_000 });

    // Alpha's thread works while Beta's is the one used last.
    await pick(open, alpha);
    await prompt().fill('Alpha question');
    await prompt().press('Enter');
    await page.getByRole('button', { name: 'Stop' }).waitFor({ timeout: 30_000 });
    await page.keyboard.press('Meta+n');
    await pick(open, beta);
    await page.getByTestId('new-thread-folder').click();
    await page.getByRole('menuitem', { name: /folder/i }).click();
    await prompt().fill('Beta question');
    await prompt().press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Beta done.' }).waitFor({ timeout: 30_000 });
    await page.keyboard.press('Meta+n');
    const folder = page.getByTestId('new-thread-folder');
    await expect.poll(() => folder.textContent()).toBe('beta');
    // Alpha's turn ends, which puts its folder first in the list.
    first.open();
    await expect.poll(() => page.getByTestId('folder-group').first().textContent(), { timeout: 30_000 }).toContain('Alpha question');
    expect(await folder.textContent()).toBe('beta');

    // A comment sent into a turn that is stopped before it read it comes back.
    await page.getByRole('navigation').getByRole('button', { name: /Beta question/ }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Beta done.' }).waitFor({ timeout: 30_000 });
    await page.keyboard.press('Meta+Shift+d');
    const review = page.getByTestId('review');
    await review.locator('.review-line.add').waitFor({ timeout: 30_000 });
    await prompt().fill('Long work');
    await prompt().press('Enter');
    await page.getByRole('button', { name: 'Stop' }).waitFor({ timeout: 30_000 });
    await review.locator('.review-line.add').hover();
    await review.locator('.review-line.add').getByRole('button', { name: /Comment on line/ }).click();
    await review.getByRole('textbox', { name: 'Comment' }).fill('Say three');
    await page.keyboard.press('Meta+Enter');
    await expect.poll(() => review.getByRole('textbox', { name: 'Comment' }).count()).toBe(0);
    await expect.poll(() => review.getByTestId('review-comment').count()).toBe(0);
    await page.getByRole('button', { name: 'Stop' }).click();
    await expect.poll(() => review.getByTestId('review-comment').allTextContents(), { timeout: 30_000 }).toHaveLength(1);
    expect(await review.getByTestId('review-comment').textContent()).toContain('Say three');

    // With auto save off, another file picked asks about the edits first.
    await page.keyboard.press('Meta+Shift+f');
    const pane = page.getByTestId('files-pane');
    const tree = pane.getByRole('navigation', { name: 'Files' });
    await tree.getByRole('button', { name: 'a.txt' }).click();
    await page.getByRole('button', { name: 'Files settings' }).click();
    await page.getByRole('menuitemcheckbox', { name: 'Auto save' }).click();
    await pane.getByRole('textbox', { name: 'File text' }).click();
    await page.keyboard.type('mine ');
    await tree.getByRole('button', { name: 'b.txt' }).click();
    const leaving = pane.getByTestId('file-leaving');
    await leaving.waitFor({ timeout: 10_000 });
    expect(await pane.locator('.files-path').textContent()).toBe('a.txt');
    await leaving.getByRole('button', { name: 'Save' }).click();
    await expect.poll(() => pane.locator('.files-path').textContent()).toBe('b.txt');
    expect(readFileSync(path.join(beta, 'a.txt'), 'utf8')).toContain('mine ');

    // Quit with a draft, and an edit not saved: both are there when the app opens again.
    await pane.getByRole('textbox', { name: 'File text' }).click();
    await page.keyboard.type('later ');
    await prompt().fill('Half a thought');
    await closeApp(open);
    open = await openApp(home);
    page = open.page;
    await page.getByRole('navigation').getByRole('button', { name: /Beta question/ }).click({ timeout: 30_000 });
    await expect.poll(() => prompt().inputValue(), { timeout: 30_000 }).toBe('Half a thought');
    await page.keyboard.press('Meta+Shift+f');
    const again = page.getByTestId('files-pane');
    await expect.poll(() => again.getByRole('textbox', { name: 'File text' }).textContent(), { timeout: 30_000 }).toContain('later ');
    expect(readFileSync(path.join(beta, 'b.txt'), 'utf8')).toBe('other\n');
    // So is a first prompt not sent.
    await page.keyboard.press('Meta+n');
    await prompt().fill('A new idea');
    await closeApp(open);
    open = await openApp(home);
    page = open.page;
    await page.getByTestId('new-thread').waitFor({ timeout: 30_000 });
    expect(await prompt().inputValue()).toBe('A new idea');
    second.open();
  });
});
