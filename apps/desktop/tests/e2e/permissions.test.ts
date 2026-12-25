// Settings > Permissions lists the commands and hosts config.toml allows or
// refuses for good, as an approval's lasting answers save them, and Remove
// takes one out of the file.
import { appendFileSync, mkdirSync, readFileSync } from 'node:fs';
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

describe.skipIf(!koda)('Settings > Permissions', () => {
  it('lists what was allowed for good and removes one from config.toml', async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    model = await scriptedModel([]);
    useModel(home, model);
    const config = path.join(home, 'koda', 'config.toml');
    appendFileSync(config, '\n[sandbox.network.domains]\n"github.com" = "allow"\n"tracker.example" = "deny"\n[sandbox.commands]\n"/r/app" = ["git commit *", "git push"]\n');
    open = await openApp(home);
    const { page } = open;
    await page.getByRole('button', { name: 'Settings' }).waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Settings' }).click();
    const settings = page.getByTestId('settings');
    await settings.getByRole('button', { name: 'Permissions' }).click();
    const list = settings.getByTestId('network-hosts');
    await expect.poll(() => list.locator('li').allTextContents(), { timeout: 15_000 }).toEqual([
      'github.comAllowedRemove',
      'tracker.exampleRefusedRemove',
    ]);
    await settings.getByRole('button', { name: 'Remove github.com' }).click();
    await expect.poll(() => list.locator('li').allTextContents()).toEqual(['tracker.exampleRefusedRemove']);
    const text = readFileSync(config, 'utf8');
    expect(text).not.toMatch(/github\.com/);
    expect(text).toMatch(/"tracker\.example" = "deny"/);

    const commands = settings.getByTestId('allowed-commands');
    expect(await commands.locator('li').allTextContents()).toEqual(['git commit *appRemove', 'git pushappRemove']);
    await settings.getByRole('button', { name: 'Remove git push in app' }).click();
    await expect.poll(() => commands.locator('li').allTextContents()).toEqual(['git commit *appRemove']);
    expect(readFileSync(config, 'utf8')).toMatch(/"\/r\/app" = \["git commit \*"\]/);
  });
});
