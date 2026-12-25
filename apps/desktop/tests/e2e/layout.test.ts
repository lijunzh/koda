// The window as Claude Code's desktop app lays it out: a short Activity
// panel, the folder and the context meter under the prompt box, and marks on
// what came while the user was elsewhere.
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

async function start(replies: Reply[], config = '') {
  const home = scratch();
  homes.push(home);
  model = await scriptedModel(replies);
  useModel(home, model, config);
  const project = path.join(home, 'project');
  mkdirSync(project);
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  const ask = async (prompt: string) => {
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill(prompt);
    await box.press('Enter');
  };
  const begin = async (prompt: string) => {
    await page.getByRole('button', { name: 'New session' }).click();
    await expect.poll(() => page.getByTestId('agent-message').count()).toBe(0);
    await ask(prompt);
  };
  const said = (text: string) => page.getByTestId('agent-message').filter({ hasText: text }).waitFor({ timeout: 30_000 });
  return { page, project, begin, ask, said };
}

describe.skipIf(!koda)('the layout', () => {
  it('keeps the Activity panel to what there is, and the folder and context under the prompt box', async () => {
    const { page, begin, ask, said } = await start([{ text: 'Hi.' }, { tool: 'Write', args: { file_path: 'a.txt', content: 'one\n' } }, { text: 'Written.' }]);
    await begin('Hello');
    await said('Hi.');
    const panel = page.getByTestId('details');
    // Nothing changed, runs or is configured: Environment alone.
    await expect.poll(() => panel.getByRole('heading').allTextContents()).toEqual(['Environment']);
    await ask('Write it');
    await said('Written.');
    await expect.poll(() => panel.getByRole('heading').allTextContents()).toEqual(['Environment', 'Changes']);

    expect(await page.getByTestId('foot-folder').textContent()).toBe('project');
    await page.locator('.composer-foot').getByRole('button', { name: 'Folder project' }).click();
    await page.getByRole('menuitem', { name: 'Copy path' }).waitFor();
    await page.keyboard.press('Escape');

    // `/context` opens what the meter opens; a click elsewhere closes it.
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('/context');
    // The command list first, then the prompt.
    await box.press('Escape');
    await box.press('Enter');
    const context = page.getByRole('dialog', { name: 'Context' });
    await context.getByRole('button', { name: 'Compact session' }).waitFor({ timeout: 30_000 });
    await page.getByTestId('transcript').click({ position: { x: 5, y: 5 } });
    await expect.poll(() => context.count()).toBe(0);
  });

  it("lists the session's MCP servers, a failed one first, and opens the dialog there", async () => {
    const servers = ['one', 'two', 'three', 'broken'].map((name) => `[mcp_servers.${name}]\ncommand = "/nonexistent/${name}"\n`).join('\n');
    const { page, begin, said } = await start([{ text: 'Hi.' }], servers);
    await begin('Hello');
    await said('Hi.');
    const card = page.getByTestId('mcp-card');
    await card.waitFor({ timeout: 30_000 });
    await expect.poll(() => card.getByText('Failed to connect').count(), { timeout: 30_000 }).toBe(3);
    await card.getByRole('button', { name: 'Show more' }).click();
    expect(await card.getByText('Failed to connect').count()).toBe(4);
    await card.getByRole('button', { name: /^two/ }).click();
    const dialog = page.getByTestId('mcp-dialog');
    await dialog.getByTestId('mcp-server').filter({ hasText: 'two' }).getByRole('button', { name: 'Hide details' }).waitFor({ timeout: 30_000 });
  });

  it('marks what came while the user was elsewhere: a dot in the list, a line in the conversation', async () => {
    const [first, second] = [gate(), gate()];
    const { page, begin, ask, said } = await start([
      { text: 'Alpha one.' },
      { text: 'Alpha two.', after: first },
      { text: 'Beta one.' },
      { text: 'Alpha three.', after: second },
      { text: 'Alpha four.' },
    ]);
    const list = page.getByRole('navigation');
    const dot = list.getByRole('img', { name: 'new since you last looked' });
    const line = page.getByTestId('new-line');
    /** The text of the row under the line. */
    const under = () => line.evaluate((el) => el.nextElementSibling?.textContent ?? '');
    await begin('Alpha question');
    await said('Alpha one.');
    await ask('Go on');
    await expect.poll(() => model!.calls(), { timeout: 30_000 }).toBe(2);

    // It ends while another session is on screen.
    await begin('Beta question');
    await expect.poll(() => model!.calls(), { timeout: 30_000 }).toBe(3);
    await said('Beta one.');
    expect(await dot.count()).toBe(0);
    first.open();
    await expect.poll(() => dot.count(), { timeout: 30_000 }).toBe(1);
    await list.getByRole('button', { name: /^Alpha question/ }).first().click();
    await said('Alpha two.');
    await expect.poll(under).toContain('Alpha two.');
    await expect.poll(() => dot.count()).toBe(0);

    // The next prompt puts the line away. It ends while another app has the keyboard.
    await ask('And then');
    await expect.poll(() => line.count()).toBe(0);
    await expect.poll(() => model!.calls(), { timeout: 30_000 }).toBe(4);
    await page.evaluate(() => window.dispatchEvent(new Event('blur')));
    second.open();
    await said('Alpha three.');
    expect(await line.count()).toBe(0);
    await page.evaluate(() => window.dispatchEvent(new Event('focus')));
    await expect.poll(under).toContain('Alpha three.');

    // Watched to its end, a reply is not new.
    await ask('Last');
    await said('Alpha four.');
    await page.evaluate(() => {
      window.dispatchEvent(new Event('blur'));
      window.dispatchEvent(new Event('focus'));
    });
    expect(await line.count()).toBe(0);
    expect(await dot.count()).toBe(0);
  });
});
