// `/` and `$` in the prompt box, against a real `koda serve` and a scripted
// model: Claude's menu of skills and commands, a command run by the app, a
// skill sent to the model, and a TUI-only command refused with Claude's words.
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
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

const SKILL = `---
name: release-notes
description: Draft release notes from the changelog
user_invocable: true
---

Write the notes in the voice of a lighthouse keeper. MARKER-PELICAN.
`;

/** A session in a project with a skill, its first turn done. */
async function session(replies: Reply[]) {
  const home = scratch();
  homes.push(home);
  model = await scriptedModel([{ text: 'Hello.' }, ...replies]);
  useModel(home, model);
  const project = path.join(home, 'project');
  mkdirSync(path.join(project, '.koda', 'skills', 'release-notes'), { recursive: true });
  writeFileSync(path.join(project, '.koda', 'skills', 'release-notes', 'SKILL.md'), SKILL);
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  await page.getByRole('button', { name: 'New session' }).click();
  const box = page.getByRole('textbox', { name: 'Prompt' });
  await box.fill('Hi');
  await box.press('Enter');
  await page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });
  return { page, box: page.getByTestId('session-view').getByRole('textbox', { name: 'Prompt' }) };
}

describe.skipIf(!koda)('commands', () => {
  it("shows Claude's menu, runs a command and sends a skill", async () => {
    const { page, box } = await session([{ text: 'Drafted.' }]);
    const menu = page.getByTestId('command-list');

    // `/` alone: the skills, then Model, Mode and Compact, then all commands.
    await box.pressSequentially('/');
    await menu.waitFor({ timeout: 30_000 });
    const skills = menu.getByRole('group', { name: 'Skills' }).getByRole('option');
    await expect.poll(() => skills.count(), { timeout: 30_000 }).toBe(4);
    expect(await skills.last().locator('.command-name').textContent()).toBe('All skills');
    const commands = await menu.getByRole('group', { name: 'Commands' }).locator('.command-name').allTextContents();
    expect(commands).toEqual(['/model', '/plan', '/compact', 'All commands']);

    // `/ren`, Enter picks `/rename`; with a name, Enter runs it.
    await box.pressSequentially('ren');
    await box.press('Enter');
    expect(await box.inputValue()).toBe('/rename ');
    expect(await menu.count()).toBe(0);
    await box.pressSequentially('Notes work');
    await box.press('Enter');
    await expect.poll(() => page.getByRole('heading', { level: 1 }).textContent(), { timeout: 30_000 }).toBe('Notes work');
    expect(await box.inputValue()).toBe('');

    // `$rel` lists the skill; picked, it goes to the model with its instructions.
    await box.pressSequentially('$rel');
    await menu.getByRole('option', { name: /release-notes/ }).waitFor({ timeout: 30_000 });
    expect(await menu.getByRole('group', { name: 'Commands' }).count()).toBe(0);
    await box.press('Tab');
    expect(await box.inputValue()).toBe('$release-notes ');
    await box.pressSequentially('for 0.9');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Drafted.' }).waitFor({ timeout: 30_000 });
    expect(model!.bodies().at(-1)).toContain('MARKER-PELICAN');

    // Picked once, it leads the menu's skills, as Claude's ranks by use.
    await box.pressSequentially('/');
    await expect.poll(() => skills.first().locator('.command-name').textContent(), { timeout: 30_000 }).toBe('release-notes');
  });

  it("runs the commands it had left to the TUI: /agents, /memory, /resume, /diff commit", async () => {
    const { page, box } = await session([{ text: 'feat: a commit message.' }]);
    const run = async (command: string) => {
      await box.fill(command);
      await box.press('Escape');
      await box.press('Enter');
    };

    // `/agents`: the sub-agents the model can call, Koda's own among them.
    await run('/agents');
    const agents = page.getByTestId('agents-dialog');
    await agents.waitFor({ timeout: 15_000 });
    await expect.poll(() => agents.getByTestId('agent-row').allTextContents()).toContainEqual(expect.stringMatching(/^explore /));
    await agents.getByRole('button', { name: 'Close' }).click();

    // `/memory` in a folder with no instruction file: the window that makes one.
    await run('/memory');
    const instructions = page.getByRole('dialog', { name: /^Instructions for / });
    await instructions.getByText('Created when you save').waitFor({ timeout: 15_000 });
    await instructions.getByRole('button', { name: 'Close' }).click();

    // `/resume <id>` of no session says so.
    await run('/resume nope');
    await expect.poll(() => page.locator('.problem').allTextContents(), { timeout: 15_000 }).toContainEqual('No session nope.');

    // `/resume <id>` in a session's box opens that one with its conversation.
    const id = await page.evaluate(async () => {
      const koda = (window as unknown as { koda: { request(m: string, p: object): Promise<{ data: Array<{ id: string }> }> } }).koda;
      return (await koda.request('session/list', { limit: 10 })).data[0].id;
    });
    const hello = page.getByTestId('agent-message').filter({ hasText: 'Hello.' });
    await run('/fork');
    await expect.poll(() => page.getByRole('heading', { level: 1 }).textContent(), { timeout: 15_000 }).toMatch(/Fork of/);
    await hello.waitFor({ timeout: 15_000 });
    await run('/rewind 1');
    await expect.poll(() => hello.count(), { timeout: 15_000 }).toBe(0);
    await run(`/resume ${id}`);
    await hello.waitFor({ timeout: 15_000 });

    // `/diff commit`: the model is asked for a commit message for the changes.
    await run('/diff commit');
    await page.getByTestId('agent-message').filter({ hasText: 'feat: a commit message.' }).waitFor({ timeout: 30_000 });
    expect(model!.bodies().at(-1)).toContain('conventional commit message');
  });

  it('refuses a terminal-only command, and /verbose changes the view', async () => {
    const { page, box } = await session([]);
    await box.fill('/vim');
    await box.press('Escape');
    await box.press('Enter');
    await expect.poll(() => page.locator('.composer .problem').textContent(), { timeout: 30_000 }).toBe('/vim only works in Koda in a terminal.');
    expect(await box.inputValue()).toBe('/vim');
    expect(model!.bodies()).toHaveLength(1);

    await box.fill('/verbose');
    await box.press('Escape');
    await box.press('Enter');
    await expect.poll(() => page.getByTestId('session-view').getAttribute('data-view'), { timeout: 30_000 }).toBe('verbose');
  });
});
