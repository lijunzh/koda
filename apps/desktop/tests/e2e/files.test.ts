// The Files pane, as Claude Code's desktop app has one: Shift+Cmd+F opens
// the thread's folder as a tree; a file picked opens beside it, code in
// colour, and what is typed is saved to it; "?" searches the folder.
import type { Locator } from 'playwright-core';
import { appendFileSync, copyFileSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
import { type Model, scriptedModel, useModel } from './model';

/** The editor's text: its lines, all drawn for files this small. */
const editorText = (editor: Locator) => editor.locator('.cm-line').allTextContents().then((lines) => lines.join('\n'));

let open: OpenApp | undefined;
let model: Model | undefined;
const homes: string[] = [];

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
});

describe.skipIf(!koda)('the files pane', () => {
  it('opens a file path clicked in the conversation, as Claude Code does', async () => {
    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(path.join(project, 'src'), { recursive: true });
    writeFileSync(path.join(project, 'notes.md'), 'first line\n');
    writeFileSync(path.join(project, 'src', 'deep.ts'), 'export const x = 1;\n');
    model = await scriptedModel([{ text: 'See `src/deep.ts:1` and [the notes](notes.md); run `npm test` after.' }]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New thread' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Where?');
    await prompt.press('Enter');
    const reply = page.getByTestId('agent-message').filter({ hasText: 'See' });
    await reply.waitFor({ timeout: 30_000 });

    // A command in code isn't a file; a path in code is, its line dropped.
    expect(await reply.getByRole('button', { name: 'npm test' }).count()).toBe(0);
    await reply.getByRole('button', { name: 'src/deep.ts:1' }).click();
    const pane = page.getByTestId('files-pane');
    const editor = pane.getByTestId('code-editor');
    await expect.poll(() => editorText(editor), { timeout: 15_000 }).toBe('export const x = 1;\n');
    // A link to a file of the folder opens it too.
    await reply.getByRole('button', { name: 'the notes' }).click();
    await expect.poll(() => pane.getByTestId('note-page').innerText(), { timeout: 15_000 }).toContain('first line');
  });

  it('reads notes: rendered, their links followed, back and forward, and the source', async () => {
    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(path.join(project, 'Home', '.obsidian'), { recursive: true });
    mkdirSync(path.join(project, 'Home', 'Lists'), { recursive: true });
    writeFileSync(
      path.join(project, 'Home', 'Garden Plan (Spring).md'),
      '---\nstatus: active\n---\n\nSee [[Seed List#Tomatoes|the seeds]] and [[Autumn Plan]].\n\nThe ==frost== is late%%, says Ana%%,\nso wait.\n\n> [!warning]- Frost\n> Cover the beds.\n\n![[Beds.png]]\n\n![map](https://example.com/map.png) ![[Report.pdf]] ![[Gone.png]]\n',
    );
    // Two pixels by one.
    writeFileSync(path.join(project, 'Home', 'Lists', 'Beds.png'), Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAIAAAB7QOjdAAAAD0lEQVR4nGM4YWNk0+MGAAi9AkVjJw0wAAAAAElFTkSuQmCC', 'base64'));
    writeFileSync(path.join(project, 'Home', 'Report.pdf'), '%PDF-1.4\n');
    writeFileSync(path.join(project, 'Home', 'Lists', 'Seed List.md'), `A line.\n\n## Greens\n\n${'A line.\n\n'.repeat(80)}## Tomatoes\n\nStart **in**doors.\n\n${'A line.\n\n'.repeat(80)}## Left over\n\n> [!tip]- Trays\n> Wash them indoors.\n`);
    model = await scriptedModel([{ text: 'It is in `Home/Garden Plan (Spring).md`; `cat Home/plan.md` shows nothing.' }]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New thread' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Where?');
    await prompt.press('Enter');
    const reply = page.getByTestId('agent-message').filter({ hasText: 'It is in' });

    // A path with spaces is a link once there is such a file; a command isn't.
    await reply.getByRole('button', { name: 'Home/Garden Plan (Spring).md' }).click({ timeout: 30_000 });
    expect(await reply.getByRole('button', { name: 'cat Home/plan.md' }).count()).toBe(0);
    const pane = page.getByTestId('files-pane');
    const note = pane.getByTestId('note-page');
    await note.getByRole('heading', { name: 'Garden Plan (Spring)' }).waitFor({ timeout: 15_000 });
    expect(await note.locator('dl').innerText()).toMatch(/status\s+active/);
    // As in Obsidian, whose vault this is.
    expect(await note.locator('mark').innerText()).toBe('frost');
    expect(await note.getByText('is late').innerText()).toBe('The frost is late,\nso wait.');
    // Folded until it is clicked.
    expect(await note.getByText('Cover the beds.').isVisible()).toBe(false);
    await note.getByText('Frost', { exact: true }).click();
    await note.getByText('Cover the beds.').waitFor();

    // A picture is drawn, under the page's content policy; one on the web is
    // a link, and nothing asks for it.
    const drawn = () => note.locator('img').evaluateAll((all) => (all as HTMLImageElement[]).map((i) => [i.alt, i.naturalWidth]));
    await expect.poll(drawn, { timeout: 10_000 }).toEqual([['Beds.png', 2]]);
    expect(await note.getByRole('link', { name: /map example\.com/ }).getAttribute('href')).toBe('https://example.com/map.png');
    await note.getByRole('button', { name: /Report\.pdf/ }).waitFor();
    await note.getByText("Gone.png isn't there").waitFor();
    // Larger, as a dialog the approvals under it know of; Esc puts only it away.
    await note.getByRole('button', { name: 'Beds.png, larger' }).click();
    const large = page.locator('[role="dialog"]', { has: page.getByRole('img', { name: 'Beds.png' }) });
    await large.waitFor();
    await page.keyboard.press('Escape');
    await large.waitFor({ state: 'detached' });
    // Made after the note, and changed: both show, with no click.
    copyFileSync(path.join(project, 'Home', 'Lists', 'Beds.png'), path.join(project, 'Home', 'Gone.png'));
    await expect.poll(drawn, { timeout: 20_000 }).toEqual([['Beds.png', 2], ['Gone.png', 2]]);
    writeFileSync(path.join(project, 'Home', 'Lists', 'Beds.png'), Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAMAAAABCAIAAACUgoPjAAAADUlEQVR4nGOwsTkBQQARJgPBONCwNgAAAABJRU5ErkJggg==', 'base64'));
    await expect.poll(drawn, { timeout: 20_000 }).toEqual([['Beds.png', 3], ['Gone.png', 2]]);

    // No such note: said so, and nothing is opened or made.
    await note.locator('a.missing', { hasText: 'Autumn Plan' }).click();
    await note.getByRole('status').getByText('No note is called “Autumn Plan”.').waitFor();

    // A note found by its name, at the heading the link names.
    await note.getByRole('link', { name: 'the seeds' }).click();
    const tomatoes = note.getByRole('heading', { name: 'Tomatoes' });
    await tomatoes.waitFor();
    const fromTop = async () => (await tomatoes.boundingBox())!.y - (await note.boundingBox())!.y;
    await expect.poll(fromTop).toBeLessThan(40);
    expect(await fromTop()).toBeGreaterThanOrEqual(0);

    // Back by its keys, though the link clicked went with its page; and
    // Forward to where the note was left, not to the heading again.
    await note.evaluate((el) => (el.scrollTop = 300));
    await expect.poll(fromTop).toBeGreaterThan(100);
    const left = await fromTop();
    await page.keyboard.press('Meta+Alt+ArrowLeft');
    await note.getByRole('heading', { name: 'Garden Plan (Spring)' }).waitFor();
    await pane.getByRole('button', { name: 'Forward' }).click();
    await tomatoes.waitFor();
    await expect.poll(async () => Math.abs((await fromTop()) - left)).toBeLessThan(2);

    // Its contents, from the marks at the edge: a click goes there.
    await note.getByRole('button', { name: 'Show contents' }).hover();
    const contents = note.getByRole('navigation', { name: 'Contents' }).getByRole('listitem');
    await expect.poll(() => contents.allTextContents()).toEqual(['Greens', 'Tomatoes', 'Left over']);
    await contents.getByRole('button', { name: 'Tomatoes' }).click();
    await expect.poll(fromTop).toBeLessThan(40);
    await expect.poll(() => contents.count()).toBe(0);

    // Found through bold words, and in a folded callout, which opens for it.
    await page.keyboard.press('ControlOrMeta+f');
    const find = pane.getByRole('textbox', { name: 'Find in file' });
    await find.fill('INDOORS');
    const count = pane.getByTestId('file-find-count');
    await expect.poll(() => count.textContent()).toBe('1 of 2');
    expect(await note.getByText('Wash them').isVisible()).toBe(false);
    await page.keyboard.press('ControlOrMeta+g');
    await expect.poll(() => count.textContent()).toBe('2 of 2');
    await note.getByText('Wash them').waitFor();
    await find.press('Enter');
    await expect.poll(() => note.getByText('Wash them').isVisible()).toBe(false);

    await pane.getByRole('button', { name: 'Source' }).click();
    await expect.poll(() => pane.getByTestId('code-editor').locator('.cm-line').first().textContent()).toBe('A line.');
    // The same words in the source, where bold ones have their marks.
    await expect.poll(() => count.textContent()).toBe('1 of 1');
    await find.fill('start');
    await find.press('Enter');
    await expect.poll(() => pane.getByTestId('code-editor').locator('.cm-found-current').textContent()).toBe('Start');
    // Still there for the next file, whose text it looks through; and for what changes on disk.
    await find.fill('beds');
    await pane.getByRole('button', { name: 'Back' }).click();
    await expect.poll(() => count.textContent()).toBe('1 of 2');
    appendFileSync(path.join(project, 'Home', 'Garden Plan (Spring).md'), '\nTwo more beds.\n');
    await expect.poll(() => count.textContent(), { timeout: 15_000 }).toBe('1 of 3');
    await expect.poll(() => pane.getByTestId('code-editor').locator('.cm-found, .cm-found-current').count()).toBe(3);
    // Esc puts away the bar from any part of it, also an arrow with nowhere to go.
    await find.fill('nowhere');
    // Playwright waits for a button that says it is off.
    await pane.getByRole('button', { name: 'Next match' }).click({ force: true });
    await expect.poll(() => find.evaluate((el) => el === document.activeElement)).toBe(true);
    await find.fill('beds');
    await expect.poll(() => count.textContent()).toBe('1 of 3');
    await pane.getByRole('button', { name: 'Next match' }).click();
    await expect.poll(() => count.textContent()).toBe('2 of 3');
    await page.keyboard.press('Escape');
    await expect.poll(() => pane.getByTestId('file-find').count()).toBe(0);
  });

  it('opens a file from the tree and saves what is typed', async () => {
    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(path.join(project, 'src'), { recursive: true });
    writeFileSync(path.join(project, 'notes.md'), 'first line\n');
    writeFileSync(path.join(project, 'src', 'deep.ts'), 'export const x = 1;\n');
    model = await scriptedModel([{ text: 'Hello.' }]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New thread' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Hi');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });

    await page.keyboard.press('Meta+Shift+f');
    const pane = page.getByTestId('files-pane');
    await pane.getByText('Open files appear here').waitFor({ timeout: 15_000 });
    const tree = pane.getByRole('navigation', { name: 'Files' });
    // Folders first.
    await tree.getByRole('button', { name: 'notes.md' }).waitFor();
    expect(await tree.locator('.tree-name').allTextContents()).toEqual(['src', 'notes.md']);

    // A file opens; typing saves it.
    await tree.getByRole('button', { name: 'notes.md' }).click();
    await pane.getByRole('button', { name: 'Source' }).click();
    const text = pane.getByRole('textbox', { name: 'File text' });
    const editor = pane.getByTestId('code-editor');
    await expect.poll(() => editorText(editor)).toBe('first line\n');
    await text.click();
    await page.keyboard.press('Meta+ArrowDown');
    await page.keyboard.type('second line\n');
    await expect.poll(() => pane.getByTestId('file-status').textContent(), { timeout: 10_000 }).toBe('Saved');
    expect(readFileSync(path.join(project, 'notes.md'), 'utf8')).toBe('first line\nsecond line\n');

    // Another file opened before auto save's wait is up: the edits are saved first.
    await page.keyboard.type('third line\n');
    await tree.getByRole('button', { name: 'src' }).click();
    await tree.getByRole('button', { name: 'deep.ts' }).click();
    await expect.poll(() => editorText(editor)).toBe('export const x = 1;\n');
    expect(readFileSync(path.join(project, 'notes.md'), 'utf8')).toBe('first line\nsecond line\nthird line\n');

    // A folder opens to its files; "?" searches the whole folder.
    const filter = tree.getByRole('textbox', { name: 'Filter files' });
    await filter.fill('?deep');
    await tree.getByRole('button', { name: 'src/deep.ts' }).waitFor({ timeout: 10_000 });
    await tree.getByRole('button', { name: 'src/deep.ts' }).click();
    await expect.poll(() => editorText(editor)).toBe('export const x = 1;\n');

    // Code in colour, the conversation's: a keyword as its keywords, a
    // number as its numbers, a name in the text's own colour. Drawn under the
    // page's content policy, which refuses styles made in a <style> element.
    const colour = (word: string) =>
      editor.locator('.cm-line span', { hasText: new RegExp(`^${word}$`) }).first().evaluate((el) => getComputedStyle(el).color);
    const like = (cls: string) =>
      page.evaluate((c) => {
        const probe = document.createElement('span');
        probe.className = c;
        document.body.append(probe);
        const value = getComputedStyle(probe).color;
        probe.remove();
        return value;
      }, cls);
    await expect.poll(() => colour('export'), { timeout: 10_000 }).toBe(await like('hljs-keyword'));
    expect(await colour('1')).toBe(await like('hljs-number'));
    expect(await colour('export')).not.toBe(await colour('1'));
    expect(await page.evaluate(() => getComputedStyle(document.body).color)).not.toBe(await colour('export'));
  });

  it('shows what changes on disk: the tree lists again, and the open file reloads unless edited, else asks', async () => {
    const home = scratch();
    homes.push(home);
    const project = path.join(home, 'project');
    mkdirSync(path.join(project, 'src'), { recursive: true });
    writeFileSync(path.join(project, 'notes.md'), 'one\n');
    model = await scriptedModel([{ text: 'Hello.' }]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New thread' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Hi');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });

    await page.keyboard.press('Meta+Shift+f');
    const pane = page.getByTestId('files-pane');
    const tree = pane.getByRole('navigation', { name: 'Files' });
    await tree.getByRole('button', { name: 'notes.md' }).waitFor({ timeout: 15_000 });
    await tree.getByRole('button', { name: 'src' }).click();
    await tree.getByRole('button', { name: 'notes.md' }).click();
    await pane.getByRole('button', { name: 'Source' }).click();
    const text = pane.getByRole('textbox', { name: 'File text' });
    const editor = pane.getByTestId('code-editor');
    await expect.poll(() => editorText(editor)).toBe('one\n');
    // The watches start a moment after the pane shows them.
    await page.waitForTimeout(500);

    // Made elsewhere, as the model's commands make them: no click, no focus.
    writeFileSync(path.join(project, 'made.txt'), 'x');
    writeFileSync(path.join(project, 'src', 'inner.ts'), 'x');
    await tree.getByRole('button', { name: 'made.txt' }).waitFor({ timeout: 10_000 });
    await tree.getByRole('button', { name: 'inner.ts' }).waitFor({ timeout: 10_000 });

    // The open file, changed elsewhere, reloads.
    writeFileSync(path.join(project, 'notes.md'), 'two\n');
    await expect.poll(() => editorText(editor), { timeout: 10_000 }).toBe('two\n');
    // Read again, not typed: nothing to save.
    expect(await pane.getByTestId('file-status').textContent()).toBe('Saved');

    // With edits not saved, they stay, and the pane says it changed:
    // Claude's choice, to save them over that version or discard them.
    const autoSave = async () => {
      await page.getByRole('button', { name: 'Files settings' }).click();
      await page.getByRole('menuitemcheckbox', { name: 'Auto save' }).click();
    };
    await autoSave();
    await text.click();
    await page.keyboard.press('Meta+ArrowDown');
    await page.keyboard.type('mine');
    writeFileSync(path.join(project, 'notes.md'), 'three\n');
    const stale = pane.getByTestId('file-stale');
    await stale.waitFor({ timeout: 10_000 });
    expect(await editorText(editor)).toBe('two\nmine');
    await stale.getByRole('button', { name: 'Discard' }).click();
    await expect.poll(() => editorText(editor), { timeout: 10_000 }).toBe('three\n');
    await expect(stale.count()).resolves.toBe(0);
    expect(readFileSync(path.join(project, 'notes.md'), 'utf8')).toBe('three\n');

    // With auto save on, edits made against what the disk no longer has
    // wait for the choice too; Save writes them over it.
    await autoSave();
    await text.click();
    await page.keyboard.press('Meta+ArrowDown');
    await page.keyboard.type('ours');
    writeFileSync(path.join(project, 'notes.md'), 'four\n');
    await stale.waitFor({ timeout: 10_000 });
    await expect.poll(() => pane.getByTestId('file-status').textContent(), { timeout: 10_000 }).toBe('Unsaved');
    expect(readFileSync(path.join(project, 'notes.md'), 'utf8')).toBe('four\n');
    await stale.getByRole('button', { name: 'Save' }).click();
    await expect.poll(() => pane.getByTestId('file-status').textContent(), { timeout: 10_000 }).toBe('Saved');
    expect(readFileSync(path.join(project, 'notes.md'), 'utf8')).toBe('three\nours');
    await expect(stale.count()).resolves.toBe(0);
  });
});
