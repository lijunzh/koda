// What the app shows of a command that takes long, and of the pull request
// one opens, against a real `koda serve`, a scripted model and a stand-in
// for GitHub's `gh`.
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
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

const URL = 'https://github.com/acme/app/pull/12';

/** What `gh pr checks` answers from now on. */
function answer(bin: string, buckets: string[]) {
  writeFileSync(path.join(bin, 'checks.json'), JSON.stringify(buckets.map((bucket) => ({ bucket }))));
}

/** A `gh` that opens one pull request, and the login shell whose PATH has it. */
function standIns(home: string) {
  const bin = path.join(home, 'bin');
  mkdirSync(bin);
  const script = (name: string, body: string) => writeFileSync(path.join(bin, name), `#!/bin/sh\n${body}\n`, { mode: 0o755 });
  writeFileSync(path.join(bin, 'view.json'), JSON.stringify({ title: 'Make the build smaller', state: 'OPEN', isDraft: false }));
  script('gh', `[ "$2" = create ] && echo ${URL} || cat "${bin}/$2.json"`);
  script('login-shell', `PATH="${bin}:$PATH"\nexport PATH\neval "$2"`);
  return { bin, shell: path.join(bin, 'login-shell') };
}

describe.skipIf(!koda)('long commands', () => {
  it('names a running command with its time, says when it moves to the background, and shows the pull request it opened', async () => {
    const home = realpathSync(scratch());
    homes.push(home);
    const until = (file: string) => `until [ -e ${file} ]; do sleep 0.1; done`;
    model = await scriptedModel([
      { tool: 'Bash', args: { command: `gh pr create --fill; ${until('opened')}`, description: 'Open the pull request' } },
      { tool: 'Bash', args: { command: `echo half way; ${until('go')}`, description: 'Run the whole test suite', timeout: 5 } },
      { text: 'The tests go on in the background.' },
      { text: 'They passed.' },
    ]);
    useModel(home, model);
    const { bin, shell } = standIns(home);
    answer(bin, ['pass', 'pending', 'pending']);
    const project = path.join(home, 'project');
    mkdirSync(project);
    open = await openApp(home, { SHELL: shell });
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, project);
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Open it and test it');
    await box.press('Enter');

    // While the command that opened it still runs.
    const working = page.getByTestId('working');
    await working.getByText('Open the pull request').waitFor({ timeout: 30_000 });
    const pull = page.getByTestId('pull-requests').getByRole('link');
    await expect.poll(() => pull.textContent(), { timeout: 30_000 }).toBe('Make the build smaller#12 · 2 of 3 checks running');
    expect(await pull.getAttribute('href')).toBe(URL);
    await expect.poll(() => page.getByTestId('command-time').textContent(), { timeout: 30_000 }).toMatch(/^ · [1-9]\d*s$/);
    if (process.env.KODA_SHOTS) await page.screenshot({ path: path.join(process.env.KODA_SHOTS, 'running.png') });

    // Read again when the turn ends: its state now.
    answer(bin, ['pass', 'fail', 'skipping']);
    writeFileSync(path.join(project, 'opened'), '');
    await page.getByText('The tests go on in the background.').waitFor({ timeout: 30_000 });
    await expect.poll(() => pull.textContent(), { timeout: 30_000 }).toBe('Make the build smaller#12 · 1 of 2 checks failed');
    const moved = page.getByRole('button', { name: 'Run the whole test suite · moved to the background after 5s' });
    await moved.click();
    const calls = page.getByTestId('lookup-calls');
    expect(await calls.locator('.tool-out').textContent()).toBe('half way\n');
    await page.getByTestId('background').getByRole('button', { name: /^Run the whole test suite/ }).waitFor();
    if (process.env.KODA_SHOTS) await page.screenshot({ path: path.join(process.env.KODA_SHOTS, 'moved.png') });

    // It ends as any background command does: the model is told, and goes on.
    writeFileSync(path.join(project, 'go'), '');
    await page.getByText('They passed.').waitFor({ timeout: 30_000 });
    await page.getByTestId('background').getByRole('button', { name: '1 finished' }).waitFor({ timeout: 30_000 });
  });
});
