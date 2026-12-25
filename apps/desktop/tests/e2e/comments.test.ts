// Commenting on the words of a reply and the lines of a file, against a real
// `koda serve`: the Comment button, the box, the comments waiting in the
// prompt box, and the message the model gets for them.
import type { Locator, Page } from 'playwright-core';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
import { gate, type Model, type Reply, scriptedModel, useModel } from './model';

let open: OpenApp | undefined;
let model: Model | undefined;
const homes: string[] = [];

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
});

/** A session in a folder with `src/count.ts`, whose first prompt got `replies[0]`. */
async function session(replies: Reply[]) {
  const home = scratch();
  homes.push(home);
  const project = path.join(home, 'project');
  mkdirSync(path.join(project, 'src'), { recursive: true });
  writeFileSync(path.join(project, 'src', 'count.ts'), 'const one = 1;\nconst two = 2;\nconst three = 3;\n');
  writeFileSync(path.join(project, 'other.txt'), 'other\n');
  model = await scriptedModel(replies);
  useModel(home, model);
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  await page.getByRole('button', { name: 'New session' }).click();
  const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
  await prompt.fill('Go');
  await prompt.press('Enter');
  const reply = page.getByTestId('agent-message').first();
  await reply.waitFor({ timeout: 30_000 });
  await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });
  return { page, prompt, reply, model };
}

/** Drag the mouse over `words` in `within`, from the start of the first to the end of the last. */
async function drag(page: Page, within: Locator, from: string, to = from) {
  const at = await within.evaluate(
    (el, [from, to]) => {
      const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
      const find = (words: string) => {
        walker.currentNode = el;
        for (let node = walker.nextNode(); node; node = walker.nextNode()) {
          const i = node.nodeValue!.indexOf(words);
          if (i < 0) continue;
          const range = document.createRange();
          range.setStart(node, i);
          range.setEnd(node, i + words.length);
          return range.getBoundingClientRect();
        }
        throw new Error(`no "${words}"`);
      };
      const a = find(from);
      const b = find(to);
      return { x1: a.left + 1, y1: a.top + a.height / 2, x2: b.right - 1, y2: b.top + b.height / 2 };
    },
    [from, to],
  );
  await page.mouse.move(at.x1, at.y1);
  await page.mouse.down();
  await page.mouse.move((at.x1 + at.x2) / 2, (at.y1 + at.y2) / 2, { steps: 4 });
  await page.mouse.move(at.x2, at.y2, { steps: 4 });
  await page.mouse.up();
}

/** The user's message in the model's second request, the one after `Go`. */
function asked(model: Model): string {
  const body = JSON.parse(model.bodies()[1]) as { messages: Array<{ role: string; content: unknown }> };
  const last = body.messages.filter((m) => m.role === 'user').at(-1)!.content;
  return typeof last === 'string' ? last : (last as Array<{ text?: string }>).map((p) => p.text ?? '').join('');
}

const REPLY = 'All 214 tests pass.\n\n- **Fix:** it takes the zone.\n- **Left:** see `src/count.ts` for the rest.';

describe.skipIf(!koda)('comments', () => {
  it('collects comments on a reply in the prompt box and sends them with what is typed', async () => {
    const { page, prompt, reply, model } = await session([{ text: REPLY }, { text: 'Done.' }]);
    const button = page.getByRole('button', { name: 'Comment', exact: true });
    const note = page.getByRole('textbox', { name: 'Comment on the selected words' });
    const chips = page.getByTestId('comments').getByRole('listitem');

    await drag(page, reply, '214 tests');
    await button.click();
    await note.fill('Which ones?');
    await note.press('Enter');
    expect(await chips.allTextContents()).toEqual(['Which ones?214 tests']);
    expect(await prompt.evaluate((el) => el === document.activeElement)).toBe(true);

    // Across two items, and a file's name, which is a button. A click elsewhere keeps the comment.
    await drag(page, reply, 'takes the zone', 'for the rest');
    await button.click();
    await note.fill('And these?');
    await prompt.click();
    await expect.poll(() => chips.count()).toBe(2);
    expect(await note.count()).toBe(0);

    // Esc drops what was written, and an edit of one that waits.
    await drag(page, reply, 'pass');
    await button.click();
    await note.fill('Not this');
    await note.press('Escape');
    expect(await chips.count()).toBe(2);
    await chips.first().getByRole('button', { name: /Which ones/ }).click();
    expect(await note.inputValue()).toBe('Which ones?');
    await note.fill('Which of them?');
    await note.press('Enter');
    expect(await chips.first().textContent()).toBe('Which of them?214 tests');

    await prompt.fill('Then stop.');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Done.' }).waitFor({ timeout: 30_000 });
    expect(asked(model)).toBe(
      '> 214 tests\n\nWhich of them?\n\n> takes the zone.\n> Left: see src/count.ts for the rest\n\nAnd these?\n\nThen stop.',
    );
    expect(await chips.count()).toBe(0);
    const sent = page.getByTestId('user-message').last();
    expect(await sent.locator('blockquote').first().textContent()).toBe('214 tests');
    expect(await sent.locator('p').allTextContents()).toEqual(['Which of them?', 'And these?\n\nThen stop.']);
    // Nothing stays marked.
    expect(await page.evaluate(() => (CSS as unknown as { highlights: Map<string, { size: number }> }).highlights.get('koda-comment')?.size)).toBe(0);
  });

  it('offers nothing for words across two messages, and copies a selection as before', async () => {
    const { page, prompt, reply } = await session([{ text: REPLY }, { text: 'Second answer.' }]);
    await prompt.fill('More');
    await prompt.press('Enter');
    const second = page.getByTestId('agent-message').filter({ hasText: 'Second answer.' });
    await second.waitFor({ timeout: 30_000 });
    const button = page.getByRole('button', { name: 'Comment', exact: true });
    await drag(page, page.getByTestId('transcript'), '214 tests', 'Second answer');
    // The button would come with the frame after the selection settles.
    const selected = () => page.evaluate(() => new Promise<string>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done(getSelection()!.toString())))));
    expect(await selected()).toContain('Second answer');
    expect(await button.count()).toBe(0);
    // A drag from selected text would carry the text along: clear it first.
    await prompt.click();
    await drag(page, reply, '214 tests');
    await button.waitFor();
    expect(await selected()).toBe('214 tests');
  });

  it('comments on lines of a file, and goes back to the file to edit one', async () => {
    const { page, prompt, reply, model } = await session([{ text: REPLY }, { text: 'Done.' }]);
    const button = page.getByRole('button', { name: 'Comment', exact: true });
    const note = page.getByRole('textbox', { name: 'Comment on the selected words' });
    const chips = page.getByTestId('comments').getByRole('listitem');
    await reply.getByRole('button', { name: 'src/count.ts' }).click();
    const editor = page.getByTestId('code-editor');
    const line = editor.locator('.cm-line');
    await line.filter({ hasText: 'const two' }).waitFor({ timeout: 30_000 });
    const second = (await line.nth(1).boundingBox())!;
    const third = (await line.nth(2).boundingBox())!;
    await page.mouse.move(second.x + 40, second.y + 8);
    await page.mouse.down();
    await page.mouse.move(third.x + 60, third.y + 8, { steps: 5 });
    await page.mouse.up();
    await button.click();
    await note.fill('Why both?');
    await note.press('Enter');
    expect(await chips.allTextContents()).toEqual(['Why both?src/count.ts:2-3']);
    await expect.poll(() => editor.locator('.cm-commented').allTextContents().then((t) => t.join('\n'))).toBe('const two = 2;\nconst three = 3;');

    // Another file is open: a click on the comment brings its own back.
    await page.getByTitle('other.txt').click();
    await expect.poll(() => line.first().textContent()).toBe('other');
    await chips.first().getByRole('button', { name: /Why both/ }).click();
    await expect.poll(() => note.inputValue(), { timeout: 15_000 }).toBe('Why both?');
    await note.fill('Why both of these?');
    await prompt.fill('Tell me.');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Done.' }).waitFor({ timeout: 30_000 });
    expect(asked(model)).toBe('src/count.ts:2-3\n> const two = 2;\n> const three = 3;\n\nWhy both of these?\n\nTell me.');
  });

  it('adds a comment to a running turn with ⌘↵, and has it back when the turn is stopped first', async () => {
    const held = gate();
    const { page, prompt, reply, model } = await session([{ text: REPLY }, { text: 'Never said.', after: held }, { text: 'Compacted.' }]);
    await prompt.fill('Work');
    await prompt.press('Enter');
    await expect.poll(() => model.calls(), { timeout: 30_000 }).toBe(2);
    await page.getByTestId('working').waitFor({ timeout: 30_000 });

    // A command typed in the box isn't sent with it, nor run.
    await prompt.fill('/context');
    await prompt.press('Escape');
    await drag(page, reply, '214 tests');
    await page.getByRole('button', { name: 'Comment', exact: true }).click();
    const note = page.getByRole('textbox', { name: 'Comment on the selected words' });
    await note.fill('Which ones?');
    await note.press('Meta+Enter');
    await page.getByTestId('steers-waiting').getByText('Which ones?').waitFor({ timeout: 30_000 });
    expect(await prompt.inputValue()).toBe('/context');
    expect(await page.getByTestId('comments').count()).toBe(0);

    await page.getByRole('button', { name: 'Stop' }).click();
    await expect.poll(() => page.getByTestId('comments').textContent().catch(() => ''), { timeout: 30_000 }).toBe('Which ones?214 tests');
    expect(await prompt.inputValue()).toBe('/context');
    held.open();
  });
});
