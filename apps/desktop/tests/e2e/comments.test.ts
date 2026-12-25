// Commenting on the words of a reply and the lines of a file, against a real
// `koda serve`: the Comment button, the box, the comments waiting in the
// prompt box, and the message the model gets for them.
import type { Locator, Page } from 'playwright-core';
import { mkdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { holdRequests, koda, type OpenApp, openApp, shutDown } from './app';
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
  writeFileSync(path.join(project, 'long.txt'), LONG);
  writeFileSync(path.join(project, 'many.ts'), MANY);
  writeFileSync(path.join(project, 'few.ts'), 'if (a) {\n}\n');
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
  return { page, prompt, reply, model, project, app };
}

/** 400 lines, one of them told apart far down. */
const LONG = Array.from({ length: 400 }, (_, i) => (i === 299 ? 'the deep one\n' : `row ${i + 1}\n`)).join('');

/** Ten functions, whose last lines are all the same. */
const MANY = Array.from({ length: 10 }, (_, i) => `function f${i}() {\n  return ${i};\n}\n`).join('');

const button = (page: Page) => page.getByRole('button', { name: 'Comment', exact: true });
const note = (page: Page) => page.getByRole('textbox', { name: 'Comment on the selected words' });
const chips = (page: Page) => page.getByTestId('comments').getByRole('listitem');
const lines = (page: Page) => page.getByTestId('code-editor').locator('.cm-line');

/** How many stretches of the conversations are marked as commented on. */
const markedNow = (page: Page) =>
  page.evaluate(() => (CSS as unknown as { highlights: Map<string, { size: number }> }).highlights.get('koda-comment')?.size ?? 0);

/** Drag over the start of `line` in the Files pane's editor. */
async function dragLine(page: Page, line: Locator) {
  const at = (await line.boundingBox())!;
  await page.mouse.move(at.x + 8, at.y + 8);
  await page.mouse.down();
  await page.mouse.move(at.x + 45, at.y + 8, { steps: 4 });
  await page.mouse.up();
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

/** The user's message in the model's request `n`, from 0: `Go`'s is the first. */
function asked(model: Model, n = 1): string {
  const body = JSON.parse(model.bodies()[n]) as { messages: Array<{ role: string; content: unknown }> };
  const last = body.messages.filter((m) => m.role === 'user').at(-1)!.content;
  return typeof last === 'string' ? last : (last as Array<{ text?: string }>).map((p) => p.text ?? '').join('');
}

const REPLY = 'All 214 tests pass.\n\n- **Fix:** it takes the zone.\n- **Left:** see `src/count.ts` for the rest.';

describe.skipIf(!koda)('comments', () => {
  it('collects comments on a reply in the prompt box and sends them with what is typed', async () => {
    const { page, prompt, reply, model } = await session([{ text: REPLY }, { text: 'Done.' }]);

    await drag(page, reply, '214 tests');
    await button(page).click();
    await note(page).fill('Which ones?');
    await note(page).press('Enter');
    expect(await chips(page).allTextContents()).toEqual(['Which ones?214 tests']);
    expect(await prompt.evaluate((el) => el === document.activeElement)).toBe(true);

    // Across two items, and a file's name, which is a button. A click elsewhere keeps the comment.
    await drag(page, reply, 'takes the zone', 'for the rest');
    await button(page).click();
    await note(page).fill('And these?');
    await prompt.click();
    await expect.poll(() => chips(page).count()).toBe(2);
    expect(await note(page).count()).toBe(0);

    // Esc drops what was written, and an edit of one that waits.
    await drag(page, reply, 'pass');
    await button(page).click();
    await note(page).fill('Not this');
    await note(page).press('Escape');
    expect(await chips(page).count()).toBe(2);
    await chips(page).first().getByRole('button', { name: /Which ones/ }).click();
    expect(await note(page).inputValue()).toBe('Which ones?');
    await note(page).fill('Which of them?');
    await note(page).press('Enter');
    expect(await chips(page).first().textContent()).toBe('Which of them?214 tests');

    await prompt.fill('Then stop.');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Done.' }).waitFor({ timeout: 30_000 });
    expect(asked(model)).toBe(
      '> 214 tests\n\nWhich of them?\n\n> takes the zone.\n> Left: see src/count.ts for the rest\n\nAnd these?\n\nThen stop.',
    );
    expect(await chips(page).count()).toBe(0);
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
    // The turn's end can still move the reply.
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });
    await drag(page, page.getByTestId('transcript'), '214 tests', 'Second answer');
    // The button would come with the frame after the selection settles.
    const selected = () => page.evaluate(() => new Promise<string>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done(getSelection()!.toString())))));
    expect(await selected()).toContain('Second answer');
    expect(await button(page).count()).toBe(0);
    // A drag from selected text would carry the text along: clear it first.
    await prompt.click();
    await drag(page, reply, '214 tests');
    await button(page).waitFor();
    expect(await selected()).toBe('214 tests');
  });

  it('comments on lines of a file, and goes back to the file to edit one', async () => {
    const { page, prompt, reply, model } = await session([{ text: REPLY }, { text: 'Done.' }]);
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
    await button(page).click();
    await note(page).fill('Why both?');
    await note(page).press('Enter');
    expect(await chips(page).allTextContents()).toEqual(['Why both?src/count.ts:2-3']);
    await expect.poll(() => editor.locator('.cm-commented').allTextContents().then((t) => t.join('\n'))).toBe('const two = 2;\nconst three = 3;');

    // Another file is open: a click on the comment brings its own back.
    await page.getByTitle('other.txt').click();
    await expect.poll(() => line.first().textContent()).toBe('other');
    await chips(page).first().getByRole('button', { name: /Why both/ }).click();
    await expect.poll(() => note(page).inputValue(), { timeout: 15_000 }).toBe('Why both?');
    await note(page).fill('Why both of these?');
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

    // Queued for after the turn, and taken back to edit with ↑.
    await drag(page, reply, 'the zone');
    await button(page).click();
    await note(page).fill('Later');
    await note(page).press('Enter');
    await prompt.press('Meta+Enter');
    await page.getByTestId('queued').getByText('Later').waitFor();
    expect(await chips(page).count()).toBe(0);
    await prompt.press('ArrowUp');
    expect(await chips(page).allTextContents()).toEqual(['Laterthe zone']);
    await chips(page).getByRole('button', { name: 'Remove this comment' }).click();
    expect(await chips(page).count()).toBe(0);

    // A command typed in the box isn't sent with it, nor run.
    await prompt.fill('/context');
    await prompt.press('Escape');
    await drag(page, reply, '214 tests');
    await button(page).click();
    await note(page).fill('Which ones?');
    await note(page).press('Meta+Enter');
    await page.getByTestId('steers-waiting').getByText('Which ones?').waitFor({ timeout: 30_000 });
    expect(await prompt.inputValue()).toBe('/context');
    expect(await page.getByTestId('comments').count()).toBe(0);

    await page.getByRole('button', { name: 'Stop' }).click();
    await expect.poll(() => page.getByTestId('comments').textContent().catch(() => ''), { timeout: 30_000 }).toBe('Which ones?214 tests');
    expect(await prompt.inputValue()).toBe('/context');
    held.open();
  });

  it('keeps a comment and the prompt when a send fails, and sends neither for an empty comment', async () => {
    const { page, prompt, reply, model, app } = await session([{ text: REPLY }, { text: 'Done.' }]);
    await prompt.fill('half a thought');
    await drag(page, reply, '214 tests');
    await button(page).click();
    await note(page).press('Meta+Enter');
    expect(await note(page).count()).toBe(1);
    expect(await prompt.inputValue()).toBe('half a thought');

    const held = await holdRequests(app, 'turn/start');
    await note(page).fill('Which ones?');
    await note(page).press('Meta+Enter');
    await expect.poll(() => held.waiting(), { timeout: 30_000 }).toBe(1);
    expect(await chips(page).count()).toBe(0);
    await prompt.fill('typed since');
    await held.fail('no server');
    await expect.poll(() => chips(page).allTextContents(), { timeout: 30_000 }).toEqual(['Which ones?214 tests']);
    expect(await prompt.inputValue()).toBe('half a thought\n\ntyped since');
    await prompt.press('Enter');
    await expect.poll(() => model.calls(), { timeout: 30_000 }).toBe(2);
    expect(asked(model)).toBe('> 214 tests\n\nWhich ones?\n\nhalf a thought\n\ntyped since');
  });

  it('leaves the first click on an approval to the approval, and adds the comment', async () => {
    const { page, prompt, reply } = await session([
      { text: REPLY },
      { tool: 'Bash', args: { command: 'rm -f other.txt' } },
      { text: 'Removed.' },
    ]);
    await prompt.fill('Remove it');
    await prompt.press('Enter');
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    // The card takes room, so the reply scrolls away: back to it, and clear of
    // the edge, where a drag scrolls by itself.
    await reply.evaluate((el) => el.scrollIntoView({ block: 'center' }));
    await drag(page, reply, '214 tests');
    await button(page).click();
    await note(page).fill('Which ones?');
    const yes = (await card.getByRole('button', { name: /Yes, delete/ }).boundingBox())!;
    await page.mouse.click(yes.x + yes.width / 2, yes.y + yes.height / 2);
    await page.getByTestId('agent-message').filter({ hasText: 'Removed.' }).waitFor({ timeout: 30_000 });
    expect(await chips(page).allTextContents()).toEqual(['Which ones?214 tests']);
  });

  it('finds a line far down a file again, and says where it has moved to', async () => {
    const { page, prompt, reply, model, project } = await session([{ text: `${REPLY}\n\nAnd \`long.txt\`.` }, { text: 'Done.' }]);
    await reply.getByRole('button', { name: 'long.txt' }).click();
    await lines(page).filter({ hasText: /^row 1$/ }).waitFor({ timeout: 30_000 });
    const deep = lines(page).filter({ hasText: 'the deep one' });
    // The editor guesses its height until it has measured a line, so the
    // line can be drawn and still out of sight: scroll until it isn't.
    const scroller = page.getByTestId('code-editor').locator('.cm-scroller');
    await expect
      .poll(
        async () => {
          await scroller.evaluate((el) => (el.scrollTop = (el.scrollHeight * 299) / 400 - 100));
          const [line, pane] = [await deep.boundingBox({ timeout: 1000 }).catch(() => null), (await scroller.boundingBox())!];
          return Boolean(line && line.y > pane.y && line.y + line.height < pane.y + pane.height);
        },
        { timeout: 30_000 },
      )
      .toBe(true);
    await dragLine(page, deep);
    await button(page).click();
    await note(page).fill('Why?');
    await note(page).press('Enter');
    expect(await chips(page).allTextContents()).toEqual(['Why?long.txt:300']);
    // The selection left in the file offers nothing once the keyboard is elsewhere.
    await dragLine(page, deep);
    await button(page).waitFor();
    await prompt.click();
    await expect.poll(() => button(page).count()).toBe(0);

    await page.getByTitle('other.txt').click();
    await expect.poll(() => lines(page).first().textContent()).toBe('other');
    await chips(page).first().getByRole('button', { name: /Why/ }).click();
    await page.getByTestId('code-editor').locator('.cm-commenting').filter({ hasText: 'the deep one' }).waitFor({ timeout: 30_000 });
    await note(page).press('Enter');

    writeFileSync(path.join(project, 'long.txt'), `new\nlines\n${LONG}`);
    await expect.poll(() => chips(page).allTextContents(), { timeout: 30_000 }).toEqual(['Why?long.txt:302']);
    await prompt.press('Enter');
    await expect.poll(() => model.calls(), { timeout: 30_000 }).toBe(2);
    expect(asked(model)).toBe('long.txt:302\n> the deep one\n\nWhy?');
  });

  it('comments in a Files window of its own, which a click on the comment leaves open', async () => {
    const { page, reply, app } = await session([{ text: REPLY }]);
    await reply.getByRole('button', { name: 'src/count.ts' }).click();
    const opened = app.waitForEvent('window');
    await page.getByTestId('side-panel').getByRole('button', { name: 'Pop out Files' }).click();
    const files = await opened;
    await lines(files).nth(1).waitFor({ timeout: 30_000 });
    await dragLine(files, lines(files).nth(1));
    await button(files).click();
    await note(files).fill('Why two?');
    await note(files).press('Enter');
    await expect.poll(() => chips(page).allTextContents()).toEqual(['Why two?src/count.ts:2']);
    // Another file is open there: the comment's own comes back, in that window.
    await files.getByTitle('other.txt').click();
    await expect.poll(() => lines(files).first().textContent()).toBe('other');
    await chips(page).first().getByRole('button', { name: /Why two/ }).click();
    await expect.poll(() => note(files).inputValue().catch(() => ''), { timeout: 30_000 }).toBe('Why two?');
    expect(files.isClosed()).toBe(false);
  });

  it('keeps a comment on the line it was on, among lines that are the same', async () => {
    const { page, prompt, reply, model, project } = await session([{ text: 'See `many.ts` and `few.ts`.' }, { text: 'Done.' }]);
    const show = async (file: string, first: string) => {
      await reply.getByRole('button', { name: file }).click();
      await expect.poll(() => lines(page).first().textContent(), { timeout: 30_000 }).toBe(first);
    };
    await show('many.ts', 'function f0() {');
    // Line 12, the end of `f3`: one character, so a double click selects it.
    const brace = (await lines(page).nth(11).boundingBox())!;
    await page.mouse.dblclick(brace.x + 9, brace.y + 8);
    await button(page).click();
    await note(page).fill('Why?');
    await note(page).press('Enter');
    expect(await chips(page).allTextContents()).toEqual(['Why?many.ts:12']);

    // A link opens its file with one click, a comment's box open or not.
    await chips(page).first().getByRole('button', { name: /Why/ }).click();
    await note(page).waitFor({ timeout: 30_000 });
    await show('few.ts', 'if (a) {');
    await show('many.ts', 'function f0() {');
    const commented = page.getByTestId('code-editor').locator('.cm-commented');
    await expect.poll(() => commented.allTextContents()).toEqual(['}']);
    expect(await chips(page).allTextContents()).toEqual(['Why?many.ts:12']);

    // Files closed after a link opened another file: the comment's own comes, not that one.
    await show('few.ts', 'if (a) {');
    await page.getByTestId('side-panel').getByRole('button', { name: 'Close Files' }).click();
    await chips(page).first().getByRole('button', { name: /Why/ }).click();
    await note(page).waitFor({ timeout: 30_000 });
    expect(await lines(page).first().textContent()).toBe('function f0() {');
    await note(page).press('Enter');

    writeFileSync(path.join(project, 'many.ts'), `// 1\n// 2\n// 3\n// 4\n// 5\n// 6\n${MANY}`);
    await expect.poll(() => chips(page).allTextContents(), { timeout: 30_000 }).toEqual(['Why?many.ts:18']);
    await prompt.press('Enter');
    await expect.poll(() => model.calls(), { timeout: 30_000 }).toBe(2);
    expect(asked(model)).toBe('many.ts:18\n> }\n\nWhy?');
  });

  it('marks the words while their comment waits, in each session, and brings them back into view', async () => {
    // Each its own: a reply that repeats itself is stopped.
    const paragraphs = Array.from({ length: 60 }, (_, i) => `Paragraph ${i + 1}, on ${'abcdefghij'[i % 10]}${i * 7919}.\n\n`).join('');
    const long = `Intro words.\n\n\`\`\`\nconst a = 1;\n\`\`\`\n\nAfter it.\n\n${paragraphs}The end.`;
    const { page, reply } = await session([{ text: long }, { text: 'Second session.' }]);
    const transcript = page.getByTestId('transcript');
    await transcript.hover();
    await page.mouse.wheel(0, -10_000);
    await expect.poll(() => transcript.evaluate((el) => el.scrollTop)).toBe(0);
    // Across a code block, whose Copy button isn't part of what it says.
    await drag(page, reply, 'words', 'After');
    await button(page).click();
    await note(page).fill('First');
    await note(page).press('Enter');
    expect(await chips(page).first().textContent()).toMatch(/^Firstwords\.\s+const a = 1;\s+After$/);
    expect(await markedNow(page)).toBe(1);

    await transcript.evaluate((el) => (el.scrollTop = el.scrollHeight));
    await chips(page).first().getByRole('button', { name: /First/ }).click();
    await expect.poll(() => transcript.evaluate((el) => el.scrollTop)).toBeLessThan(300);
    await note(page).press('Enter');

    // Another session, with a comment of its own, and back.
    await page.getByRole('button', { name: 'New session' }).click();
    await page.getByTestId('agent-message').first().waitFor({ state: 'detached', timeout: 30_000 });
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Other');
    await prompt.press('Enter');
    const second = page.getByTestId('agent-message').filter({ hasText: 'Second session.' });
    await second.waitFor({ timeout: 30_000 });
    expect(await markedNow(page)).toBe(0);
    const listed = (name: string) => page.getByRole('navigation', { name: 'Sessions' }).getByText(name, { exact: true });
    await listed('Go').click();
    await expect.poll(() => markedNow(page), { timeout: 30_000 }).toBe(1);
    expect(await chips(page).count()).toBe(1);

    // Side by side: a comment opened in one adds the one being written in the other.
    await listed('Other').click({ modifiers: ['Alt'] });
    await second.waitFor({ timeout: 30_000 });
    await drag(page, second, 'Second');
    await button(page).click();
    await note(page).fill('Theirs');
    await page.getByTestId('comments').getByRole('button', { name: /First/ }).click();
    await expect.poll(() => chips(page).count()).toBe(2);
    expect(await note(page).inputValue()).toBe('First');
    expect(await markedNow(page)).toBe(1);
  });

  it('names the lines a file has as the message goes, and says when the file changed them', async () => {
    const held = gate();
    const { page, prompt, reply, model, project } = await session([{ text: REPLY }, { text: 'First.' }, { text: 'Held.', after: held }, { text: 'Last.' }]);
    const file = path.join(project, 'src', 'count.ts');
    const text = 'const one = 1;\nconst two = 2;\nconst three = 3;\n';
    const commentOn = async (line: string) => {
      await reply.getByRole('button', { name: 'src/count.ts' }).click();
      const at = lines(page).filter({ hasText: line });
      await at.waitFor({ timeout: 30_000 });
      await dragLine(page, at);
      await button(page).click();
      await note(page).fill('Why?');
      await note(page).press('Enter');
    };
    await commentOn('const two');
    // With another file open, Files doesn't watch the comment's.
    await page.getByTitle('other.txt').click();
    await expect.poll(() => lines(page).first().textContent()).toBe('other');

    // A comment whose file can't be opened is no box; once it can, a click opens it.
    rmSync(file);
    const chip = chips(page).first().getByRole('button', { name: /Why/ });
    await chip.click();
    await page.getByTestId('files-pane').locator('.problem').waitFor({ timeout: 30_000 });
    expect(await note(page).count()).toBe(0);
    writeFileSync(file, text);
    await chip.click();
    await note(page).waitFor({ timeout: 30_000 });
    await note(page).press('Enter');
    await page.getByTitle('other.txt').click();
    await expect.poll(() => lines(page).first().textContent()).toBe('other');

    writeFileSync(file, `// a\n// b\n${text}`);
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'First.' }).waitFor({ timeout: 30_000 });
    expect(asked(model)).toBe('src/count.ts:4\n> const two = 2;\n\nWhy?');
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });

    // Queued while a turn runs, which changes the file.
    await prompt.fill('Work');
    await prompt.press('Enter');
    await expect.poll(() => model.calls(), { timeout: 30_000 }).toBe(3);
    await page.getByTestId('working').waitFor({ timeout: 30_000 });
    await commentOn('const one');
    await commentOn('const three');
    await prompt.press('Meta+Enter');
    await page.getByTestId('queued').waitFor();
    writeFileSync(file, 'const zero = 0;\nconst one = 1;\nconst two = 2;\nconst three = "three";\n');
    held.open();
    await page.getByTestId('agent-message').filter({ hasText: 'Last.' }).waitFor({ timeout: 30_000 });
    expect(asked(model, 3)).toBe(
      'src/count.ts:2\n> const one = 1;\n\nWhy?\n\nsrc/count.ts:5 (changed since)\n> const three = 3;\n\nWhy?',
    );
  });

  it('sends the comments that wait on ⌘↵, not the answer to the next step', async () => {
    const step = { tool: 'WrapUp', args: { recap: 'It is counted.', ask: 'Commit it?', answers: ['Yes, commit', 'Not yet'] } };
    const { page, prompt, reply, model } = await session([step, { text: 'Counted them all.' }, { text: 'Done.' }]);
    await page.getByTestId('next-step').waitFor({ timeout: 30_000 });
    await drag(page, reply, 'them all');
    await button(page).click();
    await note(page).fill('Not the last');
    await note(page).press('Enter');
    await prompt.press('Meta+Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Done.' }).waitFor({ timeout: 30_000 });
    expect(asked(model, 2)).toBe('> them all\n\nNot the last');
  });

  it('sends messages in order, one that waits for its file ahead of the next', async () => {
    const { page, prompt, reply, model, app } = await session([{ text: REPLY }, { text: 'Done.' }]);
    await reply.getByRole('button', { name: 'src/count.ts' }).click();
    await lines(page).nth(1).waitFor({ timeout: 30_000 });
    await dragLine(page, lines(page).nth(1));
    await button(page).click();
    await note(page).fill('Why two?');
    await note(page).press('Enter');
    const held = await holdRequests(app, 'fs/readFile');
    await prompt.press('Enter');
    await expect.poll(() => held.waiting(), { timeout: 30_000 }).toBe(1);
    await prompt.fill('And then?');
    await prompt.press('Enter');
    await expect.poll(() => prompt.inputValue()).toBe('');
    // Time for the second to have gone, had it not waited.
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
    expect(model.calls()).toBe(1);
    await held.release();
    await expect.poll(() => model.calls(), { timeout: 30_000 }).toBeGreaterThan(1);
    expect(asked(model)).toContain('Why two?');
  });

  it('goes with the words after /plan, and in a side chat stays in the side chat', async () => {
    const { page, prompt, reply, model, app } = await session([{ text: REPLY }, { text: 'Side answer.' }, { text: 'Side done.' }, { text: 'Planned.' }]);
    await drag(page, reply, '214 tests');
    await button(page).click();
    await note(page).fill('Which ones?');
    await note(page).press('Enter');

    await prompt.fill('/btw Is it so?');
    await prompt.press('Escape');
    await prompt.press('Enter');
    const side = page.getByTestId('side-chat');
    const answer = side.getByTestId('agent-message').filter({ hasText: 'Side answer.' });
    await answer.waitFor({ timeout: 30_000 });
    await side.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });
    await drag(page, answer, 'Side answer');
    await button(page).click();
    await note(page).fill('Is it?');
    await note(page).press('Meta+Enter');
    await side.getByTestId('agent-message').filter({ hasText: 'Side done.' }).waitFor({ timeout: 30_000 });
    expect(asked(model, 2)).toBe('> Side answer\n\nIs it?');
    expect(await chips(page).allTextContents()).toEqual(['Which ones?214 tests']);

    // A send that fails gives back both the words and the comment.
    const held = await holdRequests(app, 'turn/start');
    await prompt.fill('/plan Do what I say');
    await prompt.press('Escape');
    await prompt.press('Enter');
    await expect.poll(() => held.waiting(), { timeout: 30_000 }).toBe(1);
    await held.fail('no server');
    await expect.poll(() => prompt.inputValue(), { timeout: 30_000 }).toBe('/plan Do what I say');
    expect(await chips(page).count()).toBe(1);
    await prompt.press('Escape');
    await prompt.press('Enter');
    await expect.poll(() => model.calls(), { timeout: 30_000 }).toBe(4);
    expect(asked(model, 3)).toContain('> 214 tests\n\nWhich ones?\n\nDo what I say');
    expect(await chips(page).count()).toBe(0);
  });
});
