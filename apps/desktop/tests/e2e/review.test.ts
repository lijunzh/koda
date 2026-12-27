// Reviewing a turn's changes: the Changes panel shows the edit Koda made,
// line by line; a comment on a line goes back to Koda in one message with
// the others, as Claude Code's desktop app sends review comments.
import { execFileSync } from 'node:child_process';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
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

describe.skipIf(!koda)('reviewing changes', () => {
  it('shows the edit and sends a comment on a line back to Koda', async () => {
    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(project);
    const file = path.join(realpathSync(project), 'greeting.txt');
    writeFileSync(file, 'one\nhello\nthree\n');
    const held = gate();
    model = await scriptedModel([
      { tool: 'Read', args: { file_path: file } },
      { tool: 'Edit', args: { file_path: file, old_str: 'hello', new_str: 'hello, world' } },
      { text: 'Changed the greeting.' },
      { text: 'Answered.', after: held },
      { text: 'Then answered.' },
      { text: 'Kept it short.' },
    ]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New thread' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt' });
    await prompt.fill('Make the greeting friendlier');
    await prompt.press('Enter');
    // An edit may ask first, depending on the mode.
    const done = page.getByTestId('agent-message').filter({ hasText: 'Changed the greeting.' });
    const asked = page.getByTestId('request');
    await expect.poll(async () => (await done.count()) + (await asked.count()), { timeout: 30_000 }).toBeGreaterThan(0);
    if (await asked.count()) await asked.getByRole('button', { name: /^. ?Yes|^Yes/ }).click();
    await done.waitFor({ timeout: 30_000 });
    // The turn has ended (Send is back in place of Stop): comments sent while it
    // still ran would be added to it as it ends, and go nowhere.
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });

    // The row of work names the one file it changed, as Claude's does, and
    // its counts open it in Changes.
    const work = page.getByTestId('lookups');
    expect(await work.textContent()).toContain('edited greeting.txt');
    await work.getByRole('button', { name: 'Open in Changes' }).click();
    const side = page.getByTestId('side-panel');
    await side.getByRole('tab', { name: 'Changes' }).waitFor();
    const review = page.getByTestId('review');
    await review.getByTestId('review-file').filter({ hasText: 'greeting.txt' }).waitFor({ timeout: 10_000 });
    // The side panel lists the panes that can be opened; Changes is one.
    await side.getByRole('button', { name: 'Close Changes' }).click();
    await side.getByRole('button', { name: /Changes/ }).click();
    await side.getByRole('tab', { name: 'Changes' }).waitFor();
    await review.getByTestId('review-file').filter({ hasText: 'greeting.txt' }).waitFor({ timeout: 10_000 });
    const added = review.locator('.review-line.add');
    expect(await added.count()).toBe(1);
    expect(await added.textContent()).toContain('hello, world');
    expect(await review.locator('.review-line.del').textContent()).toContain('hello');

    // Unchanged lines above the change are folded to a count.
    expect(await review.locator('.review-skip').first().textContent()).toBe('\u00a0');

    // Hovering a line shows the "+" beside its number; Enter adds the comment.
    await added.hover();
    await added.getByRole('button', { name: 'Comment on line 2' }).click();
    const comment = review.getByRole('textbox', { name: 'Comment' });
    await comment.fill('Drop the comma');
    await comment.press('Enter');
    expect(await review.getByTestId('review-comment').textContent()).toContain('Drop the comma');
    await review.getByRole('button', { name: /Send 1 comment/ }).waitFor();
    // Cmd+Enter outside the pane isn't the comments': in the prompt box,
    // while a turn runs, it queues the prompt alone, and the comment waits.
    await prompt.fill('One question first');
    await prompt.press('Enter');
    await page.getByRole('button', { name: 'Stop' }).waitFor({ timeout: 30_000 });
    await prompt.fill('Then this');
    await prompt.press('Meta+Enter');
    await expect.poll(() => page.getByTestId('queued').locator('.queued-text').allTextContents()).toEqual(['Then this']);
    held.open();
    await page.getByTestId('agent-message').filter({ hasText: 'Then answered.' }).waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });
    expect(await review.getByTestId('review-comment').count()).toBe(1);
    expect(model.bodies().some((body) => body.includes('Drop the comma'))).toBe(false);
    // In the pane, Cmd+Enter sends every comment.
    await review.getByTestId('review-comment').locator('.comment-text').click();
    await page.keyboard.press('Meta+Enter');

    await page.getByTestId('agent-message').filter({ hasText: 'Kept it short.' }).waitFor({ timeout: 30_000 });
    const sent = page.getByTestId('user-message').last();
    expect(await sent.textContent()).toContain('Comments on your changes');
    expect(model.bodies().at(-1)).toContain('greeting.txt:2');
    expect(model.bodies().at(-1)).toContain('Drop the comma');
    expect(await review.getByTestId('review-comment').count()).toBe(0);

    // Closing the tab leaves the list of panes; Shift+Cmd+D opens Changes again, Cmd+. hides the panel.
    await side.getByRole('button', { name: 'Close Changes' }).click();
    // (Background tasks isn't listed: nothing ran in the background, as in Claude.)
    await side.getByRole('button', { name: /Terminal/ }).waitFor();
    expect(await page.getByTestId('review').count()).toBe(0);
    await page.keyboard.press('Meta+Shift+d');
    await page.getByTestId('review').waitFor();
    await page.keyboard.press('Meta+.');
    await expect.poll(() => page.getByTestId('side-panel').isVisible()).toBe(false);
  });

  it("shows what a command changed, against the last commit, in a repository", async () => {
    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(project);
    const git = (...args: string[]) =>
      execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd: project });
    git('init', '-q', '-b', 'main');
    writeFileSync(path.join(project, 'greeting.txt'), 'hello\n');
    git('add', 'greeting.txt');
    git('commit', '-q', '-m', 'first');
    // Past the largest new file the comparison has.
    writeFileSync(path.join(project, 'dump.log'), 'x'.repeat(5 * 1024 * 1024));
    // The only change comes from a command: no Edit, so no turn diff.
    model = await scriptedModel([
      { tool: 'Bash', args: { command: "printf 'made by a command\\n' > made.txt && printf 'again\\n' >> greeting.txt" } },
      { text: 'Ran it.' },
    ]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New thread' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt' });
    await prompt.fill('Make a file');
    await prompt.press('Enter');
    const done = page.getByTestId('agent-message').filter({ hasText: 'Ran it.' });
    const asked = page.getByTestId('request');
    await expect.poll(async () => (await done.count()) + (await asked.count()), { timeout: 30_000 }).toBeGreaterThan(0);
    if (await asked.count()) await asked.getByRole('button', { name: /^. ?Yes|^Yes/ }).click();
    await done.waitFor({ timeout: 30_000 });

    // The Changes card lists both files, against the last commit (no remote).
    await expect.poll(() => page.getByTestId('changes-base').textContent(), { timeout: 15_000 }).toBe('HEAD → working tree');
    await page.getByTitle('Open in Changes').filter({ hasText: 'made.txt' }).waitFor({ timeout: 15_000 });

    // The pane shows the working tree by default: the new file and the edit.
    await page.getByRole('button', { name: 'Side panel' }).click();
    const side = page.getByTestId('side-panel');
    await side.getByRole('button', { name: /Changes/ }).click();
    const review = page.getByTestId('review');
    expect(await review.getByTestId('review-heading').textContent()).toBe('HEAD → working tree');
    await review.getByTestId('review-file').filter({ hasText: 'made.txt' }).waitFor({ timeout: 10_000 });
    const lines = await review.locator('.review-line.add').allTextContents();
    expect(lines.join('\n')).toContain('made by a command');
    expect(lines.join('\n')).toContain('again');
    // The one left out is counted.
    expect(await review.getByTestId('left-out').textContent()).toContain('1 more new file isn’t shown.');
    // Its menu names the comparison; the turn made no edit of Koda's own.
    await review.getByRole('button', { name: 'Changes to show' }).click();
    // A choice of views, so each is a radio item, the working tree checked.
    const all = page.getByRole('menuitemradio', { name: /All changes/ });
    await all.waitFor();
    expect(await all.getAttribute('aria-checked')).toBe('true');
    expect(await page.getByRole('menuitemradio', { name: /Turn 1/ }).count()).toBe(0);
    await page.keyboard.press('Escape');

    // The file list shows from the start, as Claude's: each file with its
    // counts, the new one in green; a click shows a folded file again.
    const list = review.getByRole('navigation', { name: 'Changed files' });
    await list.waitFor();
    const made = list.getByRole('button', { name: /made\.txt/ });
    expect(await made.locator('.review-list-name').getAttribute('class')).toContain('added');
    expect(await made.textContent()).toContain('+1');
    // A count of nothing isn't shown.
    expect(await made.textContent()).not.toContain('−');
    expect(await list.getByRole('button', { name: /greeting\.txt/ }).locator('.review-list-name').getAttribute('class')).toContain(
      'modified',
    );
    const madeRow = review.getByTestId('review-file').filter({ hasText: 'made.txt' }).locator('.review-path');
    await madeRow.click();
    expect(await madeRow.getAttribute('aria-expanded')).toBe('false');
    await made.click();
    expect(await madeRow.getAttribute('aria-expanded')).toBe('true');
    // The button and Shift+Cmd+Y hide and show it.
    await review.getByRole('button', { name: 'Show files' }).click();
    expect(await list.count()).toBe(0);
    await page.keyboard.press('ControlOrMeta+Shift+y');
    await list.waitFor();

    // The "⋯" menu folds every file, unfolds them, and turns word wrap off.
    const settings = () => review.getByRole('button', { name: 'Changes settings' }).click();
    const rows = review.locator('.review-path');
    await settings();
    await page.getByRole('menuitem', { name: 'Collapse all files' }).click();
    expect(await rows.evaluateAll((all) => all.map((r) => r.getAttribute('aria-expanded')))).toEqual(['false', 'false']);
    await settings();
    await page.getByRole('menuitem', { name: 'Expand all files' }).click();
    expect(await rows.evaluateAll((all) => all.map((r) => r.getAttribute('aria-expanded')))).toEqual(['true', 'true']);
    await settings();
    await page.getByRole('menuitemcheckbox', { name: 'Word wrap' }).click();
    expect(await review.getAttribute('class')).toContain('no-wrap');

    // Find: every place the text occurs, ignoring case; Enter moves on, Esc closes.
    await review.getByRole('button', { name: 'Find in changes' }).click();
    const box = review.getByRole('textbox', { name: 'Find in changes' });
    await box.fill('AGAIN');
    expect(await review.getByTestId('search-count').textContent()).toBe('1 of 1');
    expect(await review.locator('mark.current').textContent()).toBe('again');
    await box.fill('a');
    const count = Number((await review.getByTestId('search-count').textContent())!.split(' of ')[1]);
    expect(count).toBeGreaterThan(2);
    await box.press('Enter');
    expect(await review.getByTestId('search-count').textContent()).toBe(`2 of ${count}`);
    await box.press('Shift+Enter');
    await box.press('Shift+Enter');
    expect(await review.getByTestId('search-count').textContent()).toBe(`${count} of ${count}`);
    await box.fill('nowhere at all');
    expect(await review.getByTestId('search-count').textContent()).toBe('No results');
    await box.press('Escape');
    expect(await box.count()).toBe(0);
    expect(await review.locator('mark').count()).toBe(0);
    // Cmd+F (Ctrl+F) opens it again.
    await page.keyboard.press('ControlOrMeta+f');
    await box.waitFor();
  });
});
