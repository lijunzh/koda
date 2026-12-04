// What the server says that belongs to no session, against a real
// `koda serve`: a config file's warning shows over the panes, as the TUI
// prints it, until dismissed.
import { appendFileSync } from 'node:fs';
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

describe.skipIf(!koda)('server notes', () => {
  it("shows a config file's warning until it is dismissed", async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([]);
    useModel(home, model);
    appendFileSync(path.join(home, 'koda', 'config.toml'), 'modle = "typo"\n');
    open = await openApp(home);
    const { page } = open;
    const note = page.getByTestId('server-note');
    await note.waitFor({ timeout: 30_000 });
    expect(await note.textContent()).toContain('modle');
    await note.getByRole('button', { name: 'Dismiss' }).click();
    await expect.poll(() => note.count(), { timeout: 10_000 }).toBe(0);
  });
});
