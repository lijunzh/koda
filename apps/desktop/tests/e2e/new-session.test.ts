// A new session, as Claude Code's desktop app starts one: the prompt box
// with the folder, the model and the mode under it, and nothing started
// until the first prompt.
import { mkdirSync, readFileSync, realpathSync } from 'node:fs';
import path from 'node:path';
import type { Page } from 'playwright-core';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { koda, type OpenApp, openApp, shutDown } from './app';
import { type Model, scriptedModel, useModel } from './model';

/** The open session's folder: the first line of its title's tooltip. */
const folderShown = async (page: Page) =>
  (await page.getByRole('heading', { level: 1 }).getAttribute('title'))?.split('\n')[0] ?? null;

let open: OpenApp | undefined;
let model: Model | undefined;
const homes: string[] = [];

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
  model?.close();
  model = undefined;
});

describe.skipIf(!koda)('a new session', () => {
  it('asks for a folder once, starts with the first prompt in the mode picked, offers the folder again; Settings set the theme and the notes vault', async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([{ text: 'First answer.' }, { text: 'Second answer.' }]);
    useModel(home, model);
    const project = path.join(home, 'project');
    mkdirSync(project);
    open = await openApp(home);
    const { app, page } = open;
    // The app's settings and caches are the test's own, not the real app's.
    expect(await app.evaluate(({ app }) => app.getPath('userData'))).toContain(home);
    // The app opens on a new session: nothing is started, and no folder is known.
    await page.getByTestId('new-session').waitFor({ timeout: 30_000 });
    // Koda's logo, bundled with the page and allowed by its content policy.
    await expect.poll(() => page.getByTestId('logo').first().evaluate((img: HTMLImageElement) => img.naturalWidth)).toBeGreaterThan(0);
    expect(await page.getByTestId('new-session-folder').textContent()).toBe('Choose a folder');
    await page.getByText('No sessions yet.').waitFor();

    // Plan, picked before the session exists.
    await page.getByRole('button', { name: 'Mode', exact: true }).click();
    await page.getByRole('menuitemradio', { name: /Plan/ }).click();
    expect(await page.getByRole('button', { name: 'Mode', exact: true }).textContent()).toBe('Plan');

    // The first prompt asks for the folder in the system's dialog, then starts the session there.
    let asked = 0;
    await app.evaluate(({ dialog }, picked) => {
      const g = globalThis as { folderDialogs?: number };
      g.folderDialogs = 0;
      dialog.showOpenDialog = (async () => {
        g.folderDialogs = (g.folderDialogs ?? 0) + 1;
        return { canceled: false, filePaths: [picked] };
      }) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    const prompt = page.getByRole('textbox', { name: 'Prompt' });
    await prompt.fill('Alpha question');
    await prompt.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'First answer.' }).waitFor({ timeout: 30_000 });
    expect(await folderShown(page)).toBe(realpathSync(project));
    expect(await page.getByRole('button', { name: 'Mode', exact: true }).textContent()).toBe('Plan');
    asked = await app.evaluate(() => (globalThis as { folderDialogs?: number }).folderDialogs ?? 0);
    expect(asked).toBe(1);

    // Cmd+N: another new session, in the same folder without asking again.
    await page.keyboard.press('Meta+n');
    await page.getByTestId('new-session').waitFor();
    expect(await page.getByTestId('new-session-folder').textContent()).toBe('project');
    const again = page.getByRole('textbox', { name: 'Prompt' });
    await again.fill('Beta question');
    await again.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Second answer.' }).waitFor({ timeout: 30_000 });
    expect(await app.evaluate(() => (globalThis as { folderDialogs?: number }).folderDialogs ?? 0)).toBe(1);
    await page.getByRole('navigation').getByRole('button', { name: /Beta question/ }).waitFor();

    // Settings: the theme follows the system until one is chosen, and the choice is kept.
    const theme = () => page.evaluate(() => document.documentElement.dataset.theme ?? 'system');
    expect(await theme()).toBe('system');
    await page.getByRole('button', { name: 'Settings' }).click();
    const settings = page.getByTestId('settings');
    await settings.getByRole('group', { name: 'Theme' }).getByRole('button', { name: 'Dark' }).click();
    expect(await theme()).toBe('dark');
    await page.emulateMedia({ colorScheme: 'light' });
    expect(await page.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe('rgb(26, 26, 25)');
    await settings.getByRole('group', { name: 'Transcript width' }).getByRole('button', { name: 'Wide' }).click();
    expect(await page.evaluate(() => document.documentElement.dataset.width)).toBe('wide');
    expect(JSON.parse((await page.evaluate(() => window.localStorage.getItem('koda.prefs'))) ?? '{}')).toMatchObject({
      theme: 'dark',
      width: 'wide',
    });
    // The view the app opens in: picking one shows it at once.
    await settings.getByRole('button', { name: 'Conversation' }).click();
    await settings.getByRole('group', { name: 'Default transcript view' }).getByRole('button', { name: 'Verbose' }).click();
    expect(await page.getByTestId('session-view').getAttribute('data-view')).toBe('verbose');
    // The notes vault: a folder picked in the system's dialog, saved in
    // Koda's config.toml, and cleared from it.
    mkdirSync(path.join(home, 'notes'));
    const vault = realpathSync(path.join(home, 'notes'));
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, vault);
    await settings.getByRole('button', { name: 'Notes' }).click();
    await expect.poll(() => settings.getByTestId('notes-vault').textContent()).toBe('Not set');
    await settings.getByRole('button', { name: 'Choose…' }).click();
    await expect.poll(() => settings.getByTestId('notes-vault').textContent()).toBe(vault);
    const configFile = path.join(home, 'koda', 'config.toml');
    expect(readFileSync(configFile, 'utf8')).toContain(`notes_vault = ${JSON.stringify(vault)}`);
    await settings.getByRole('button', { name: 'Clear' }).click();
    await expect.poll(() => settings.getByTestId('notes-vault').textContent()).toBe('Not set');
    expect(readFileSync(configFile, 'utf8')).not.toContain('notes_vault');
    // The desktop app's switches reach the main process, which holds the computer awake.
    await settings.getByRole('button', { name: 'Desktop app' }).click();
    await settings.getByRole('switch', { name: 'Keep computer awake' }).click();
    await expect
      .poll(() => app.evaluate(({ powerSaveBlocker }) => [0, 1, 2, 3].some((id) => powerSaveBlocker.isStarted(id))))
      .toBe(true);
    await settings.getByRole('switch', { name: 'Keep computer awake' }).click();
    await expect
      .poll(() => app.evaluate(({ powerSaveBlocker }) => [0, 1, 2, 3].some((id) => powerSaveBlocker.isStarted(id))))
      .toBe(false);
    await page.keyboard.press('Escape');
    expect(await page.getByTestId('settings').count()).toBe(0);
    // Cmd+, opens it again.
    await page.keyboard.press('Meta+,');
    await page.getByTestId('settings').getByRole('group', { name: 'Theme' }).getByRole('button', { name: 'System' }).click();
    expect(await theme()).toBe('system');
  });

  it('runs a command typed before the session, or says why it waits, and sends the model neither', async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([{ text: 'A plan.' }]);
    useModel(home, model);
    const project = path.join(home, 'project');
    mkdirSync(project);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByTestId('new-session').waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    const prompt = page.getByRole('textbox', { name: 'Prompt' });
    // As typed by a person: the menu is open when Enter comes.
    const run = async (typed: string) => {
      await prompt.fill('');
      await prompt.pressSequentially(typed);
      await prompt.press('Enter');
    };

    await run('/key');
    await page.getByTestId('api-keys').waitFor({ timeout: 30_000 });
    await page.keyboard.press('Escape');
    await page.getByTestId('settings').waitFor({ state: 'detached', timeout: 30_000 });
    expect(await prompt.inputValue()).toBe('');

    await run('/compact');
    await page.getByText('/compact works once the session has started. Send a first message to start it.').waitFor({ timeout: 30_000 });
    expect(await prompt.inputValue()).toBe('/compact');

    // Koda's own skills have these words, and take neither.
    for (const command of ['/review', '/mcp']) {
      await run(command);
      await page.getByText(`${command} works once the session has started.`).waitFor({ timeout: 30_000 });
      expect(await prompt.inputValue()).toBe(command);
    }
    // What follows a command that takes nothing isn't lost.
    await run('/new fix the test');
    await page.getByText('/new takes no arguments.').waitFor({ timeout: 30_000 });
    expect(await prompt.inputValue()).toBe('/new fix the test');

    await run('/model');
    await page.getByRole('menu', { name: 'Model' }).waitFor({ timeout: 30_000 });
    await page.keyboard.press('Escape');
    // The scripted server lists no models: a name can't be checked, and isn't saved.
    await run('/model no-such-model');
    await page.getByText(/couldn't list the models of .*, so it can't check no-such-model/).waitFor({ timeout: 30_000 });
    expect(readFileSync(path.join(home, 'koda', 'config.toml'), 'utf8')).not.toContain('no-such-model');

    // `/` offers only what works here.
    await prompt.fill('');
    await prompt.pressSequentially('/');
    const commands = page.getByTestId('command-list').getByRole('group', { name: 'Commands' }).locator('.command-name');
    await expect.poll(() => commands.allTextContents(), { timeout: 30_000 }).toEqual(['/model', '/plan', 'All commands']);
    // Koda's own `debug` skill has "model" in its description, and doesn't take the Enter.
    await run('/provider');
    await page.getByRole('menu', { name: 'Model' }).waitFor({ timeout: 30_000 });
    await page.keyboard.press('Escape');
    await run('/skills');
    await page.getByText('Choose a folder first').waitFor({ timeout: 30_000 });
    await run('/new');
    await expect.poll(() => prompt.inputValue(), { timeout: 30_000 }).toBe('');
    await run('/help');
    await expect.poll(() => commands.count(), { timeout: 30_000 }).toBe(8);

    // None of it started a session or reached the model.
    await page.getByText('No sessions yet.').waitFor();
    expect(model.calls()).toBe(0);

    // `/plan` with a prompt starts one in Plan, with that prompt.
    await run('/plan sort the list');
    await page.getByTestId('agent-message').filter({ hasText: 'A plan.' }).waitFor({ timeout: 30_000 });
    expect(await page.getByRole('button', { name: 'Mode', exact: true }).textContent()).toBe('Plan');
    const sent = model.bodies().join();
    expect(sent).toContain('sort the list');
    expect(sent).not.toContain('/plan sort');

    // `/resume` with that session's id, shortened, opens it with its turns.
    const id = await page.evaluate(async () => {
      const koda = (window as unknown as { koda: { request(method: string, params: object): Promise<{ data: Array<{ id: string }> }> } }).koda;
      return (await koda.request('session/list', { limit: 10 })).data[0].id;
    });
    await page.keyboard.press('Meta+n');
    await page.getByTestId('new-session').waitFor({ timeout: 30_000 });
    await run('/skills');
    await page.getByTestId('command-list').getByRole('group', { name: 'Skills' }).waitFor({ timeout: 30_000 });
    expect(await prompt.inputValue()).toBe('$');
    await run('/resume nope');
    await page.getByText('No session nope.').waitFor({ timeout: 30_000 });
    await run(`/resume ${id.slice(0, 13)}`);
    await page.getByTestId('agent-message').filter({ hasText: 'A plan.' }).waitFor({ timeout: 30_000 });
    expect(model.calls()).toBe(1);

    // An archived one is shown too, to read.
    await page.keyboard.press('Meta+n');
    await page.getByTestId('new-session').waitFor({ timeout: 30_000 });
    await page.evaluate((sessionId) => (window as unknown as { koda: { request(m: string, p: object): Promise<unknown> } }).koda.request('session/archive', { sessionId }), id);
    await page.getByText('No sessions yet.').waitFor({ timeout: 30_000 });
    await run(`/resume ${id}`);
    await page.getByTestId('agent-message').filter({ hasText: 'A plan.' }).waitFor({ timeout: 30_000 });
  });
});
