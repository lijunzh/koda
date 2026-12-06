// Each session's side panel is its own, as Claude Code's panes are ("The
// terminal opens in your session's working directory"): switching to
// another session and back finds the same Terminal shell, with what it
// printed, and the same Browser page, hidden meanwhile, never drawn over the
// other session. A popped-out Terminal's window stays open through the
// switch; Changes docks back. The side chat, with its answer and what is
// typed in its box, unsaved edits in Files and Changes' line comments are
// there when you come back. Archiving or deleting a session closes its
// shell and its page.
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import type { AddressInfo } from 'node:net';
import path from 'node:path';
import type { ElectronApplication, Locator, Page } from 'playwright-core';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
import { type Model, scriptedModel, useModel } from './model';

let open: OpenApp | undefined;
let model: Model | undefined;
let site: http.Server | undefined;
const homes: string[] = [];

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
  site?.close();
  site = undefined;
});

/** What a terminal shows, from its accessibility tree (WebGL draws on a canvas). */
const screenOf = (page: Page) => page.locator('[data-testid=terminal-pane] .xterm-accessibility-tree').first();
/** The shell's process id, as `echo shell-$$` printed it last. */
const pidOf = async (page: Page) => [...(await screenOf(page).innerText()).matchAll(/^shell-(\d+)$/gm)].at(-1)?.[1];

/** Whether process `pid` is still running. */
function alive(pid: string): boolean {
  try {
    process.kill(Number(pid), 0);
    return true;
  } catch {
    return false;
  }
}

/** Each Browser view's visibility, in the app's window. */
const views = (app: ElectronApplication) =>
  app.evaluate(({ BrowserWindow }) =>
    BrowserWindow.getAllWindows()
      .find((w) => w.webContents.getURL().startsWith('app://'))!
      .contentView.children.map((v) => (v as unknown as { getVisible(): boolean }).getVisible()),
  );

/** Count the shells the main process closes, as it asks the server. */
async function countTerminations(app: ElectronApplication): Promise<() => Promise<number>> {
  await app.evaluate(() => {
    const g = globalThis as unknown as {
      kodaTestConnection: { request(method: string, params: unknown): Promise<unknown> };
      terminated: unknown[];
    };
    g.terminated = [];
    const real = g.kodaTestConnection.request.bind(g.kodaTestConnection);
    g.kodaTestConnection.request = (method, params) => {
      if (method === 'command/exec/terminate') g.terminated.push(params);
      return real(method, params);
    };
  });
  return () => app.evaluate(() => (globalThis as unknown as { terminated: unknown[] }).terminated.length);
}

const editorText = (editor: Locator) => editor.locator('.cm-line').allTextContents().then((lines) => lines.join('\n'));
type Answer = Parameters<typeof scriptedModel>[0][number];

/** An app with a project folder, a site to browse, and the model's answers. */
async function start(answers: Array<string | Answer> | ((project: string) => Array<string | Answer>), files: Record<string, string> = {}) {
  site = http.createServer((_req, res) => {
    res.writeHead(200, { 'content-type': 'text/html' });
    res.end('<title>Page one</title><p>one</p>');
  });
  await new Promise<void>((resolve) => site!.listen(0, '127.0.0.1', resolve));
  const base = `127.0.0.1:${(site.address() as AddressInfo).port}`;
  const home = scratch();
  homes.push(home);
  mkdirSync(path.join(home, 'project'));
  const project = realpathSync(path.join(home, 'project'));
  for (const [name, text] of Object.entries(files)) writeFileSync(path.join(project, name), text);
  const script = typeof answers === 'function' ? answers(project) : answers;
  model = await scriptedModel(script.map((a) => (typeof a === 'string' ? { text: a } : a)));
  useModel(home, model);
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, project);
  const ask = async (prompt: string, answer: string) => {
    await page.getByRole('button', { name: 'New session' }).click();
    await expect.poll(() => page.getByTestId('agent-message').count()).toBe(0);
    const box = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await box.fill(prompt);
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: answer }).waitFor({ timeout: 30_000 });
  };
  /** Cmd+J, and the shell's process id once it says it. */
  const shell = async () => {
    await page.keyboard.press('Meta+j');
    await expect.poll(() => screenOf(page).innerText(), { timeout: 15_000 }).toContain("In Koda's sandbox");
    await page.getByTestId('terminal-pane').locator('.xterm').click();
    await page.keyboard.type('echo shell-$$\n');
    await expect.poll(() => pidOf(page), { timeout: 15_000 }).toMatch(/^\d+$/);
    return (await pidOf(page))!;
  };
  /** Shift+Cmd+B, and the site in it. */
  const browse = async () => {
    await page.keyboard.press('Meta+Shift+b');
    const address = page.getByTestId('browser-pane').getByRole('textbox', { name: 'Address' });
    await address.fill(base);
    await address.press('Enter');
    await expect.poll(() => views(app), { timeout: 15_000 }).toEqual([true]);
  };
  return { app, page, ask, shell, browse, project, list: page.getByRole('navigation') };
}

describe.skipIf(!koda)('each session’s panes', () => {
  it('keeps a session’s shell and page while another session is shown, and gives them back', async () => {
    const { app, page, ask, shell, browse, list } = await start(['First answer.', 'Second answer.']);
    await ask('Alpha question', 'First answer.');
    const alpha = await shell();
    await page.keyboard.type('echo printed-before-$((40+2))\n');
    await expect.poll(() => screenOf(page).innerText(), { timeout: 15_000 }).toContain('printed-before-42');
    await browse();
    const terminated = await countTerminations(app);

    // Another session, past the second the Terminal used to wait for its
    // pane before closing its shell: Alpha's page is kept, hidden, not drawn
    // over Beta; its shell runs on.
    await ask('Beta question', 'Second answer.');
    expect(await page.getByTestId('side-panel').count()).toBe(0);
    await expect.poll(() => views(app)).toEqual([false]);
    await page.waitForTimeout(2_000);
    expect(await views(app)).toEqual([false]);
    expect(await terminated()).toBe(0);
    expect(alive(alpha)).toBe(true);
    // Beta's Terminal is its own shell.
    const beta = await shell();
    expect(beta).not.toBe(alpha);
    expect(await screenOf(page).innerText()).not.toContain('printed-before-42');

    // Back to Alpha: its panel as it was left, the Browser in front with
    // its page shown again, and the same shell with what it printed.
    await list.getByRole('button', { name: /Alpha question/ }).click();
    const side = page.getByTestId('side-panel');
    await side.getByRole('tab', { name: 'Browser', selected: true }).waitFor({ timeout: 10_000 });
    expect(await side.getByRole('tab').allInnerTexts()).toEqual(['Terminal', 'Browser']);
    await expect.poll(() => views(app)).toEqual([true]);
    const port = (site!.address() as AddressInfo).port;
    expect(await page.getByTestId('browser-pane').getByRole('textbox', { name: 'Address' }).inputValue()).toBe(`http://127.0.0.1:${port}/`);
    await side.getByRole('tab', { name: 'Terminal' }).click();
    await expect.poll(() => views(app)).toEqual([false]);
    await expect.poll(() => screenOf(page).innerText(), { timeout: 10_000 }).toContain('printed-before-42');
    await page.getByTestId('terminal-pane').locator('.xterm').click();
    await page.keyboard.type('clear; echo shell-$$\n');
    await expect.poll(() => pidOf(page), { timeout: 15_000 }).toBe(alpha);
    expect(await terminated()).toBe(0);
    expect(alive(beta)).toBe(true);

    // Closing its tab closes it.
    await side.getByRole('button', { name: 'Close Terminal' }).click();
    await expect.poll(terminated, { timeout: 15_000 }).toBe(1);
    await expect.poll(() => alive(alpha), { timeout: 15_000 }).toBe(false);
  });

  it('closes a session’s shell and page when it is archived or deleted', async () => {
    const { app, page, ask, shell, browse, list } = await start(['First answer.', 'Second answer.']);
    await ask('Alpha question', 'First answer.');
    const alpha = await shell();
    await browse();
    await ask('Beta question', 'Second answer.');
    const beta = await shell();
    const terminated = await countTerminations(app);
    await page.waitForTimeout(1_500);
    expect(await terminated()).toBe(0);
    expect(await views(app)).toEqual([false]);

    // Alpha, not on screen, archived from its row: its shell and page go.
    const row = list.getByTestId('folder-group').getByRole('listitem').filter({ hasText: 'Alpha question' });
    await row.hover();
    await row.getByRole('button', { name: 'Session actions' }).click();
    await page.getByRole('menuitem', { name: 'Archive' }).click();
    await expect.poll(terminated, { timeout: 30_000 }).toBe(1);
    await expect.poll(() => views(app)).toEqual([]);
    await expect.poll(() => alive(alpha), { timeout: 15_000 }).toBe(false);
    expect(alive(beta)).toBe(true);

    // Beta, on screen, deleted: its shell goes too.
    await app.evaluate(({ dialog }) => {
      dialog.showMessageBox = (async () => ({ response: 0, checkboxChecked: false })) as unknown as typeof dialog.showMessageBox;
    });
    await page.getByRole('button', { name: 'Session menu' }).click();
    await page.getByRole('menuitem', { name: 'Delete' }).click();
    await page.getByTestId('new-session').waitFor({ timeout: 30_000 });
    await expect.poll(terminated, { timeout: 30_000 }).toBe(2);
    await expect.poll(() => alive(beta), { timeout: 15_000 }).toBe(false);
  });

  it('keeps a popped-out Terminal open while another session is shown, and docks Changes back', async () => {
    const { app, page, ask, shell, list } = await start(['First answer.', 'Second answer.']);
    await ask('Alpha question', 'First answer.');
    const alpha = await shell();
    const side = page.getByTestId('side-panel');
    const opened = app.waitForEvent('window');
    await side.getByRole('button', { name: 'Pop out Terminal' }).click();
    const terminal = await opened;
    await terminal.getByTestId('popped-out-pane').waitFor({ timeout: 10_000 });
    await page.keyboard.press('Meta+Shift+d');
    await side.getByRole('tab', { name: 'Changes', selected: true }).waitFor();
    const second = app.waitForEvent('window');
    await side.getByRole('button', { name: 'Pop out Changes' }).click();
    const changes = await second;
    await changes.getByTestId('popped-out-pane').waitFor({ timeout: 10_000 });

    // Beta shown: the Terminal's window stays, its shell answering there;
    // Changes, drawn from Alpha's conversation, closes its window.
    await ask('Beta question', 'Second answer.');
    await expect.poll(() => changes.isClosed()).toBe(true);
    expect(terminal.isClosed()).toBe(false);
    await terminal.locator('.xterm').click();
    await terminal.keyboard.type('clear; echo shell-$$\n');
    await expect.poll(() => pidOf(terminal), { timeout: 15_000 }).toBe(alpha);

    // Back to Alpha: Changes is a tab again; the Terminal is still popped
    // out, and Dock brings the same shell into the panel.
    await list.getByRole('button', { name: /Alpha question/ }).click();
    await side.getByRole('tab', { name: 'Changes' }).waitFor({ timeout: 10_000 });
    expect(await side.getByRole('tab', { name: 'Terminal' }).count()).toBe(0);
    await terminal.getByRole('button', { name: 'Dock Terminal' }).click();
    await expect.poll(() => terminal.isClosed()).toBe(true);
    await side.getByRole('tab', { name: 'Terminal', selected: true }).waitFor();
    await page.getByTestId('terminal-pane').locator('.xterm').click();
    await page.keyboard.type('clear; echo shell-$$\n');
    await expect.poll(() => pidOf(page), { timeout: 15_000 }).toBe(alpha);
  });

  it('keeps the side chat, with its answer and what is typed in its box, while another session is shown', async () => {
    const { app, page, ask, list } = await start(['First answer.', 'Side answer: three.', 'Second answer.']);
    const sideChats = () => app.evaluate(() => (globalThis as unknown as { kodaTestSideChats: { size: number } }).kodaTestSideChats.size);
    await ask('Alpha question', 'First answer.');
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });
    await page.getByRole('textbox', { name: 'Prompt', exact: true }).click();
    await page.keyboard.press('Meta+;');
    const chat = page.getByTestId('side-chat');
    await chat.getByText('No messages yet').waitFor({ timeout: 15_000 });
    const box = page.getByRole('textbox', { name: 'Side chat prompt' });
    await box.fill('How many retries?');
    await box.press('Enter');
    await chat.getByTestId('agent-message').filter({ hasText: 'Side answer: three.' }).waitFor({ timeout: 30_000 });
    await box.fill('and a follow-up, not sent');

    // Beta shown: the side chat's fork stays.
    await ask('Beta question', 'Second answer.');
    expect(await page.getByTestId('side-chat').count()).toBe(0);
    await page.waitForTimeout(1_000);
    expect(await sideChats()).toBe(1);

    // Back to Alpha: the side chat in front, its answer and its box as left.
    await list.getByRole('button', { name: /Alpha question/ }).click();
    await page.getByRole('tab', { name: 'Side chat', selected: true }).waitFor({ timeout: 10_000 });
    await chat.getByTestId('agent-message').filter({ hasText: 'Side answer: three.' }).waitFor({ timeout: 10_000 });
    expect(await chat.getByTestId('user-message').allTextContents()).toEqual(['How many retries?']);
    expect(await box.inputValue()).toBe('and a follow-up, not sent');
    expect(await sideChats()).toBe(1);

    // Closing its tab still deletes it.
    await page.getByRole('button', { name: 'Close Side chat' }).click();
    await expect.poll(sideChats).toBe(0);
  });

  it('keeps unsaved Files edits and Changes’ line comments while another session is shown', async () => {
    const { page, ask, list, project } = await start(
      (folder) => [
        { tool: 'Read', args: { file_path: path.join(folder, 'greeting.txt') } },
        { tool: 'Edit', args: { file_path: path.join(folder, 'greeting.txt'), old_str: 'hello', new_str: 'hello, world' } },
        'Changed the greeting.',
        'Second answer.',
      ],
      { 'greeting.txt': 'one\nhello\nthree\n' },
    );
    await page.getByRole('button', { name: 'New session' }).click();
    const prompt = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await prompt.fill('Make the greeting friendlier');
    await prompt.press('Enter');
    // An edit may ask first, depending on the mode.
    const done = page.getByTestId('agent-message').filter({ hasText: 'Changed the greeting.' });
    const asked = page.getByTestId('request');
    await expect.poll(async () => (await done.count()) + (await asked.count()), { timeout: 30_000 }).toBeGreaterThan(0);
    if (await asked.count()) await asked.getByRole('button', { name: 'Yes', exact: true }).click();
    await done.waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });

    // A comment on the changed line, not sent.
    await page.keyboard.press('Meta+Shift+d');
    const review = page.getByTestId('review');
    const added = review.locator('.review-line.add');
    await added.first().waitFor({ timeout: 10_000 });
    await added.hover();
    await added.getByRole('button', { name: 'Comment on line 2' }).click();
    await review.getByRole('textbox', { name: 'Comment' }).fill('Drop the comma');
    await review.getByRole('textbox', { name: 'Comment' }).press('Enter');
    await review.getByRole('button', { name: /Send 1 comment/ }).waitFor();

    // An edit in Files, with auto save off: not saved.
    await page.keyboard.press('Meta+Shift+f');
    const files = page.getByTestId('files-pane');
    await files.getByRole('button', { name: 'Files settings' }).click();
    await page.getByRole('menuitemcheckbox', { name: 'Auto save' }).click();
    await files.getByRole('navigation', { name: 'Files' }).getByRole('button', { name: 'greeting.txt' }).click();
    const editor = files.getByTestId('code-editor');
    await expect.poll(() => editorText(editor)).toBe('one\nhello, world\nthree\n');
    await files.getByRole('textbox', { name: 'File text' }).click();
    await page.keyboard.press('Meta+ArrowDown');
    await page.keyboard.type('four, not saved');
    await expect.poll(() => files.getByTestId('file-status').textContent()).toBe('Unsaved (⌘S)');

    // Beta shown, then Alpha again: the edit and the comment are there, and
    // the file on disk is as it was.
    await ask('Beta question', 'Second answer.');
    await page.waitForTimeout(1_000);
    await list.getByRole('button', { name: /Make the greeting friendlier/ }).click();
    const side = page.getByTestId('side-panel');
    await side.getByRole('tab', { name: 'Files', selected: true }).waitFor({ timeout: 10_000 });
    await expect.poll(() => editorText(editor), { timeout: 10_000 }).toBe('one\nhello, world\nthree\nfour, not saved');
    expect(await files.getByTestId('file-status').textContent()).toBe('Unsaved (⌘S)');
    expect(readFileSync(path.join(project, 'greeting.txt'), 'utf8')).toBe('one\nhello, world\nthree\n');
    await side.getByRole('tab', { name: 'Changes' }).click();
    expect(await review.getByTestId('review-comment').textContent()).toContain('Drop the comma');
    await review.getByRole('button', { name: /Send 1 comment/ }).waitFor();

    // Saved now, once.
    await side.getByRole('tab', { name: 'Files' }).click();
    await files.getByRole('textbox', { name: 'File text' }).click();
    await page.keyboard.press('Meta+s');
    await expect.poll(() => files.getByTestId('file-status').textContent(), { timeout: 10_000 }).toBe('Saved');
    expect(readFileSync(path.join(project, 'greeting.txt'), 'utf8')).toBe('one\nhello, world\nthree\nfour, not saved');
  });
});
