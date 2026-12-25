// A session's goal, its background commands and forking it, driven as a
// user would against a real `koda serve` and a scripted model.
import { execFileSync } from 'node:child_process';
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

async function session(replies: Reply[], setUp?: (project: string) => void) {
  const home = scratch();
  homes.push(home);
  model = await scriptedModel(replies);
  useModel(home, model);
  const project = path.join(home, 'project');
  mkdirSync(project);
  setUp?.(project);
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  await page.getByRole('button', { name: 'New session' }).click();
  await page.getByRole('textbox', { name: 'Prompt' }).waitFor({ timeout: 30_000 });
  return page;
}

describe.skipIf(!koda)('session extras', () => {
  it('leaves output scrolled back where it is when its command ends', async () => {
    let project = '';
    const lines = 'for n in $(seq 1 200); do echo line $n; done';
    const page = await session(
      [
        { tool: 'Bash', args: { command: `${lines}; until [ -e go ]; do sleep 0.1; done`, description: 'Build it', background: true } },
        { tool: 'Bash', args: { command: `echo serving; until [ -e stop ]; do sleep 0.1; done; ${lines}`, description: 'Serve it', background: true } },
        { text: 'Started both.' },
        { text: 'It is built.' },
        { text: 'It has stopped.' },
      ],
      (folder) => (project = folder),
    );
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Build and serve');
    await box.press('Enter');
    const background = page.getByTestId('background');
    await background.getByRole('button', { name: /^Serve it/ }).waitFor({ timeout: 30_000 });
    await background.getByRole('button', { name: /^Build it/ }).click();
    const pane = page.getByTestId('background-pane');
    const output = pane.getByRole('region', { name: 'Output' });
    await output.getByText('line 200').waitFor({ timeout: 30_000 });
    const top = () => output.evaluate((el) => el.scrollTop);
    await expect.poll(top, { timeout: 30_000 }).toBeGreaterThan(1000);
    // Again if the app read more output before it saw this: that puts it back at its end.
    const scrolled = () =>
      output.evaluate(async (el) => {
        el.scrollTo(0, 700);
        // The scroll is told in the next frame, before what is asked for in it.
        for (let n = 0; n < 2; n++) await new Promise((done) => requestAnimationFrame(done));
        return el.scrollTop;
      });
    await expect.poll(scrolled, { timeout: 30_000 }).toBe(700);
    // Its row moves past the one that still runs, to Finished.
    writeFileSync(path.join(project, 'go'), '');
    await pane.getByText('Finished 1').waitFor({ timeout: 30_000 });
    expect(await top()).toBe(700);

    // What another prints as it ends with the panel hidden is there when it
    // shows again, at its end.
    const served = pane.getByTestId('background-task').filter({ hasText: 'Serve it' });
    await served.getByRole('button', { name: /^Serve it/ }).click();
    const its = served.getByRole('region', { name: 'Output' });
    await its.getByText('serving').waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Hide side panel' }).click();
    writeFileSync(path.join(project, 'stop'), '');
    await background.getByRole('button', { name: '2 finished' }).waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Side panel', exact: true }).click();
    await its.getByText('line 200').waitFor({ timeout: 30_000 });
    // At once: it is drawn and scrolled together.
    expect(await its.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight)).toBeLessThan(2);
  });

  it('lists a background command by name, shows its output as it comes, and stops it', async () => {
    const command = `echo first line; until [ -e go ]; do sleep 0.1; done; echo second line; sleep 120${' ; true'.repeat(100)}`;
    let project = '';
    const page = await session(
      [{ tool: 'Bash', args: { command, description: 'Watch the build', background: true } }, { text: 'Started it.' }],
      (folder) => (project = folder),
    );
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Start the watcher');
    await box.press('Enter');
    const background = page.getByTestId('background');
    await background.waitFor({ timeout: 30_000 });
    // The Activity panel has its name and time, not the script.
    const row = background.getByRole('button', { name: /^Watch the build/ });
    expect(await row.textContent()).toMatch(/^Watch the buildRunning · /);
    expect(await background.textContent()).not.toContain('first line');

    // Picked there, it is open in Background tasks: the command cut short, its output live.
    await row.click();
    const task = page.getByTestId('background-pane').getByTestId('background-task');
    const output = task.getByTestId('task-output');
    await output.getByText('first line').waitFor({ timeout: 30_000 });
    expect(await output.textContent()).toBe('OutputLivefirst line\n');
    writeFileSync(path.join(project, 'go'), '');
    await output.getByText('second line').waitFor({ timeout: 30_000 });
    const script = task.locator('.task-box code').first();
    const height = async () => (await script.boundingBox())!.height;
    const cut = await height();
    await task.getByRole('button', { name: 'Show all' }).click();
    await expect.poll(height, { timeout: 30_000 }).toBeGreaterThan(cut);
    await task.getByRole('button', { name: 'Show less' }).click();
    await expect.poll(height, { timeout: 30_000 }).toBe(cut);

    // Stopped, it is among the finished, open as it was, its output kept.
    await task.getByRole('button', { name: 'Show all' }).click();
    await task.getByRole('button', { name: 'Stop' }).click();
    await page.getByTestId('background-pane').getByText('Finished 1').waitFor({ timeout: 30_000 });
    await expect.poll(() => output.textContent(), { timeout: 30_000 }).toBe('Outputfirst line\nsecond line\n');
    await task.getByRole('button', { name: 'Show less' }).waitFor();
    await page.getByRole('button', { name: 'Hide side panel' }).click();
    await background.getByRole('button', { name: '1 finished' }).click();
    await task.waitFor();
  });

  it('stops a background command from the Activity panel', async () => {
    const page = await session([{ tool: 'Bash', args: { command: 'sleep 120', background: true } }, { text: 'Started it.' }]);
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Start the watcher');
    await box.press('Enter');
    const background = page.getByTestId('background');
    // Without a description it goes by its command.
    await background.getByRole('button', { name: /^sleep 120/ }).waitFor({ timeout: 30_000 });
    await background.getByRole('button', { name: 'Stop sleep 120', exact: true }).click();
    await background.getByRole('button', { name: '1 finished' }).waitFor({ timeout: 30_000 });
    expect(await background.getByRole('button', { name: /sleep 120/ }).count()).toBe(0);
  });

  it('sets a goal, pauses and clears it', async () => {
    // The first turn Koda starts on the goal waits at its model call until the
    // test is done clicking: no turn ends, and redraws the goal, meanwhile.
    const goalTurn = gate();
    const page = await session([{ text: 'All done.' }, { text: 'All done.', after: goalTurn }]);
    // What the app hears about the goal and the turns, and when the test
    // clicked, for the failure message: this test failed once on CI (#1859)
    // and in none of 115 runs after, so a recurrence has to say why itself.
    const t0 = Date.now();
    await open!.app.evaluate((_e, t0) => {
      type Message = { method?: string; params?: unknown };
      const g = globalThis as unknown as {
        goalLog: string[];
        kodaTestConnection: { on(event: string, f: (batch: Message[]) => void): void };
      };
      g.goalLog = [];
      g.kodaTestConnection.on('messages', (batch) => {
        for (const m of batch) {
          if (!m.method || /delta|tokenUsage|item\//.test(m.method)) continue;
          const p = m.params as { goal?: { status?: string; objective?: string } } | undefined;
          g.goalLog.push(`${Date.now() - t0}ms ${m.method} ${p?.goal ? `${p.goal.status} "${p.goal.objective}"` : ''}`);
        }
      });
    }, t0);
    const mark = (what: string) => open!.app.evaluate((_e, [what, t0]) => (globalThis as unknown as { goalLog: string[] }).goalLog.push(`${Date.now() - (t0 as number)}ms TEST ${what}`), [what, t0] as const);
    // A session starts with its first prompt.
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Hello');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'All done.' }).first().waitFor({ timeout: 30_000 });
    // The first turn has ended (Send is back in place of Stop): the goal is set
    // on an idle session, and no turn of the user's is counted toward it later.
    const send = page.getByRole('button', { name: 'Send', exact: true });
    await send.waitFor({ timeout: 30_000 });
    // Set with `/goal`, as in Claude Code: the indicator above the prompt box
    // shows once the server has set it and said so.
    await box.fill('/goal Keep the tests green');
    await box.press('Enter');
    await mark('goal set');
    const goal = page.getByTestId('goal');
    await expect.poll(() => goal.textContent(), { timeout: 30_000 }).toContain('◎ /goal active');
    await goal.getByRole('button', { name: /goal active/ }).click();
    const details = page.getByTestId('goal-details');
    expect(await details.textContent()).toContain('Keep the tests green');
    const pause = details.getByRole('button', { name: 'Pause' });
    await pause.waitFor({ timeout: 30_000 });
    await pause.click();
    await mark('pause clicked');
    // Resume is there once the server has paused it: the line has been redrawn, and Clear is where it stays.
    await details.getByRole('button', { name: 'Resume' }).waitFor({ timeout: 30_000 });
    expect(await goal.textContent()).toMatch(/goal paused/);
    await details.getByRole('button', { name: 'Clear' }).click();
    await mark('clear clicked');
    try {
      await expect.poll(() => goal.count(), { timeout: 30_000 }).toBe(0);
      // The turn that waited ends now, with its goal gone: it doesn't bring the goal back.
      goalTurn.open();
      await send.waitFor({ timeout: 30_000 });
      expect(await goal.count()).toBe(0);
    } catch (error) {
      const log = await open!.app.evaluate(() => (globalThis as unknown as { goalLog: string[] }).goalLog.join('\n'));
      throw new Error(`The goal's indicator didn't go after Clear, or came back: ${(error as Error).message}\nWhat the app heard:\n${log}`);
    } finally {
      goalTurn.open();
    }
  });

  it('forks the session into a copy it opens', async () => {
    const page = await session([{ text: 'First answer.' }]);
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Original question');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'First answer.' }).waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Session menu' }).click();
    await page.getByRole('menuitem', { name: /Fork/ }).click();
    await page.getByRole('navigation').getByRole('button', { name: /Fork of/ }).waitFor({ timeout: 30_000 });
    // The list hears of the fork in a broadcast; the pane opens it when the
    // request is answered, and shows its conversation a moment after that.
    await expect.poll(() => page.getByRole('heading', { level: 1 }).textContent(), { timeout: 30_000 }).toMatch(/Fork of/);
    await page.getByTestId('agent-message').filter({ hasText: 'First answer.' }).waitFor({ timeout: 30_000 });
    expect(await page.getByTestId('agent-message').filter({ hasText: 'First answer.' }).count()).toBe(1);
  });
  it('shows the folder, the branch and the notes vault, each with its menu', async () => {
    let vault = '';
    const page = await session([{ text: 'Hi.' }], (project) => {
      const git = (...args: string[]) =>
        execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], { cwd: project });
      git('init', '-q', '-b', 'feature');
      git('commit', '-q', '--allow-empty', '-m', 'first');
      vault = path.join(path.dirname(project), 'vault');
      mkdirSync(vault);
    });
    await open!.app.evaluate(
      async ({ shell }, vault) => {
        const g = globalThis as unknown as {
          opened: string[];
          kodaTestConnection: { request(method: string, params: unknown): Promise<unknown> };
        };
        g.opened = [];
        shell.openPath = async (folder: string) => {
          g.opened.push(folder);
          return '';
        };
        await g.kodaTestConnection.request('config/batchWrite', {
          edits: [{ keyPath: 'notes_vault', value: vault, mergeStrategy: 'replace' }],
        });
      },
      realpathSync(vault),
    );
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('Hello');
    await box.press('Enter');
    const card = page.getByTestId('environment');
    await card.getByRole('button', { name: 'Branch feature' }).waitFor({ timeout: 30_000 });
    // The model shows under the prompt box, not here.
    expect(await card.textContent()).not.toContain('stub');

    // What Copy writes, kept in the page, so this test leaves the clipboard
    // alone (clipboard.test.ts writes the real one).
    await page.evaluate(() => {
      const w = window as unknown as { copied: string[] };
      w.copied = [];
      Object.defineProperty(navigator.clipboard, 'writeText', {
        value: async (text: string) => void w.copied.push(text),
      });
    });
    await card.getByRole('button', { name: 'Branch feature' }).click();
    await card.getByRole('menuitem', { name: 'Copy branch name' }).click();
    await expect.poll(() => page.evaluate(() => (window as unknown as { copied: string[] }).copied)).toEqual(['feature']);

    await card.getByRole('button', { name: 'Notes vault vault' }).click();
    await card.getByRole('menuitem', { name: 'Show in Finder' }).click();
    await card.getByRole('button', { name: 'Folder project' }).click();
    await card.getByRole('menuitem', { name: 'Show in Finder' }).click();
    await expect
      .poll(() => open!.app.evaluate(() => (globalThis as unknown as { opened: string[] }).opened))
      .toEqual([realpathSync(vault), realpathSync(path.join(path.dirname(vault), 'project'))]);
  });
});
