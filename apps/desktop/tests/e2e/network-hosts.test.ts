// Settings > Network lists the hosts config.toml allows or refuses for good,
// as a network approval's "Yes, and don't ask again" saves them, and Remove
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

describe.skipIf(!koda)('Settings > Network', () => {
  it('lists the saved hosts and removes one from config.toml', async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    model = await scriptedModel([]);
    useModel(home, model);
    const config = path.join(home, 'koda', 'config.toml');
    appendFileSync(config, '\n[sandbox.network.domains]\n"github.com" = "allow"\n"tracker.example" = "deny"\n');
    open = await openApp(home);
    const { page } = open;
    await page.getByRole('button', { name: 'Settings' }).waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Settings' }).click();
    const settings = page.getByTestId('settings');
    await settings.getByRole('button', { name: 'Network' }).click();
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
  });
});
