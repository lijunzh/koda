// What Koda waits on you for, answered in the window, against a real
// `koda serve` and a scripted model: an approval (yes, and no with what to
// do instead) and the model's question.
import { existsSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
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

/**
 * A new thread in a project with `notes.txt`, its model scripted with `replies`, and `prompt` sent. `prepare` puts more in
 * the project and gives what goes in the config file; `env` adds to the app's environment.
 */
async function turn(replies: Reply[], prompt: string, prepare?: (project: string) => string, env?: Record<string, string>) {
  const home = scratch();
  homes.push(home);
  model = await scriptedModel(replies);
  const project = path.join(home, 'project');
  mkdirSync(project);
  useModel(home, model, prepare?.(realpathSync(project)));
  writeFileSync(path.join(project, 'notes.txt'), 'keep me\n');
  open = await openApp(home, env);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  await page.getByRole('button', { name: 'New thread' }).click();
  const box = page.getByRole('textbox', { name: 'Prompt' });
  await box.fill(prompt);
  await box.press('Enter');
  return { page, home, notes: path.join(project, 'notes.txt') };
}

describe.skipIf(!koda)('requests', () => {
  it('asks before a forced rm, says so everywhere, and runs it on Yes', async () => {
    const { page, notes } = await turn([{ tool: 'Bash', args: { command: 'rm -f notes.txt' } }, { text: 'Removed it.' }], 'Remove the notes');
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    // The delete is named up front; the command is behind a click.
    expect(await card.textContent()).toContain("Deletes notes.txt. Koda can't bring that back");
    expect(await card.textContent()).not.toContain('rm -f notes.txt');
    await card.getByRole('button', { name: 'Show the command' }).click();
    expect(await card.getByTestId('approval-command').textContent()).toContain('rm -f notes.txt');
    // Nothing is marked, so Cmd+Enter doesn't delete.
    await page.keyboard.press('Meta+Enter');
    expect(await card.count()).toBe(1);
    expect(await page.getByTestId('working').textContent()).toContain('Waiting for your approval');
    // The list's mark comes with the server's notice of the thread's status, on its own.
    await expect.poll(() => page.getByRole('navigation').textContent(), { timeout: 30_000 }).toContain('needs you');
    expect(existsSync(notes)).toBe(true);

    await card.getByRole('button', { name: /Yes, delete/ }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Removed it.' }).waitFor({ timeout: 30_000 });
    expect(existsSync(notes)).toBe(false);
    expect(await page.getByTestId('request').count()).toBe(0);
  });

  it('asks before a closed file is read, and opens it for the thread', async () => {
    const asks = { tool: 'RequestFolderAccess', args: { paths: ['family/trip.md'], reason: 'It should have the date.' } };
    const { page } = await turn([asks, { text: 'Read it.' }], 'When is the trip?', (project) => {
      const family = path.join(project, 'family');
      mkdirSync(family);
      writeFileSync(path.join(family, 'trip.md'), 'May 4');
      return `\n[folder_access]\n${JSON.stringify(family)} = "ask"\n`;
    });
    const card = page.getByTestId('folder-approval');
    await card.waitFor({ timeout: 30_000 });
    const text = await card.textContent();
    for (const said of ['Let this thread read a closed file?', 'It should have the date.', 'family/trip.md', 'Goes to ']) expect(text).toContain(said);
    await card.getByRole('button', { name: /Open it for this thread/ }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Read it.' }).waitFor({ timeout: 30_000 });
    expect(await page.getByTestId('request').count()).toBe(0);
    expect(model!.bodies().at(-1)).toContain('until the thread closes');
  });

  it('reads the calendar turned on in Settings, once the user says yes, and links the event', async () => {
    // Made-up calendars and events, in place of a Mac's.
    const env = { KODA_MAC_READER: path.join(__dirname, '../../../../koda-server/tests/fake-mac-reader.sh') };
    const week = { tool: 'ReadCalendar', args: { from: '2027-01-04', to: '2027-01-10', reason: 'To see what is planned.' } };
    const link = 'ical://ekevent/E1?method=show&options=more';
    const replies = [{ text: 'Hello.' }, week, { text: `The dentist, at eight. [Calendar, Tuesday](${link})` }];
    const { page, home } = await turn(replies, 'Hi', undefined, env);
    await page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });

    await page.getByRole('button', { name: 'Settings' }).click();
    const settings = page.getByTestId('settings');
    await settings.getByRole('button', { name: 'Mac apps' }).click();
    await settings.getByRole('switch', { name: 'Calendar' }).click();
    await settings.getByRole('checkbox', { name: /Home/ }).check();
    await settings.getByText('1 of 2 calendars').waitFor({ timeout: 15_000 });
    expect(await settings.getByRole('checkbox', { name: /Work/ }).isChecked()).toBe(false);
    // The tick shows before it is saved.
    await expect.poll(() => readFileSync(path.join(home, 'koda', 'config.toml'), 'utf8')).toContain('cal-home');
    await settings.getByRole('button', { name: 'Close settings' }).click();

    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('What is on this week?');
    await box.press('Enter');
    const card = page.getByTestId('mac-apps-approval');
    await card.waitFor({ timeout: 30_000 });
    const text = await card.textContent();
    for (const said of ['Let this thread read your calendar?', 'To see what is planned.', 'Calendar: Home', 'Stays on this Mac']) expect(text).toContain(said);
    await card.getByRole('button', { name: /Yes, in this thread/ }).click();
    const event = page.getByRole('link', { name: 'Calendar, Tuesday' });
    await event.waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Read 2 events' }).click();
    expect(await page.getByTestId('mac-reading').textContent()).toContain('Home, Monday to Sunday');
    // It opens in Calendar, through the system.
    await open!.app.evaluate(({ shell }) => {
      const g = globalThis as unknown as { opened: string[] };
      g.opened = [];
      shell.openExternal = (async (url: string) => void g.opened.push(url)) as typeof shell.openExternal;
    });
    await event.click();
    await expect.poll(() => open!.app.evaluate(() => (globalThis as unknown as { opened: string[] }).opened)).toEqual([link]);
  });

  it('shows a waiting approval again after the connection drops, and the pane goes on', async () => {
    const { page, notes } = await turn([{ tool: 'Bash', args: { command: 'rm -f notes.txt' } }, { text: 'Removed it.' }], 'Remove the notes');
    await page.getByTestId('request').waitFor({ timeout: 30_000 });
    // The connection drops; the server, and the thread's turn waiting on
    // the approval, go on.
    await open!.app.evaluate(() => {
      const g = globalThis as unknown as {
        states: string[];
        kodaTestConnection: { on(event: string, f: (status: { state: string }) => void): void; client?: { close(): void } };
      };
      g.states = [];
      g.kodaTestConnection.on('status', (status) => g.states.push(status.state));
      g.kodaTestConnection.client?.close();
    });
    await expect
      .poll(() => open!.app.evaluate(() => (globalThis as unknown as { states: string[] }).states.join(' ')), { timeout: 30_000 })
      .toMatch(/reconnecting.* connected$/);
    // The pane joined its thread again: the approval is back, and answering
    // it lets the turn finish in view.
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    expect(await card.textContent()).toContain('Deletes notes.txt');
    await card.getByRole('button', { name: /Yes, delete/ }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Removed it.' }).waitFor({ timeout: 30_000 });
    expect(existsSync(notes)).toBe(false);
  });

  it('saves a network host for good with Yes, always', async () => {
    // `.example` never resolves: the proxy asks, and once allowed the
    // connection fails without leaving the machine.
    const { page, notes } = await turn(
      [{ tool: 'Bash', args: { command: 'curl -sS https://saved.example/ || true' } }, { text: 'Fetched.' }],
      'Fetch it',
    );
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    expect(await card.textContent()).toContain('saved.example');
    await card.getByRole('button', { name: /Yes, always/ }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Fetched.' }).waitFor({ timeout: 30_000 });
    expect(await page.getByTestId('request').count()).toBe(0);
    const config = path.join(path.dirname(path.dirname(notes)), 'koda', 'config.toml');
    expect(readFileSync(config, 'utf8')).toMatch(/"saved\.example" = "allow"/);
  });

  it('refuses with what to do instead, which reaches the model', async () => {
    const { page, notes } = await turn([{ tool: 'Bash', args: { command: 'rm -f notes.txt' } }, { text: 'Understood.' }], 'Remove the notes');
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    const instead = card.getByRole('textbox', { name: 'What Koda should do instead' });
    // Its letter, the last one, goes to the box.
    await card.getByRole('button', { name: 'Show the command' }).focus();
    await page.keyboard.press('c');
    expect(await instead.evaluate((box) => box === document.activeElement)).toBe(true);
    expect(await instead.inputValue()).toBe('');
    await instead.fill('Move it to old/ instead');
    await instead.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Understood.' }).waitFor({ timeout: 30_000 });
    expect(existsSync(notes)).toBe(true);
    expect(model!.bodies().at(-1)).toContain('Move it to old/ instead');
  });

  it('leaves Esc to an open menu, Find and the feedback box, then answers it', async () => {
    const { page, notes } = await turn([{ tool: 'Bash', args: { command: 'rm -f notes.txt' } }, { text: 'Removed it.' }], 'Remove the notes');
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    // The model menu, opened from the prompt box: Esc closes it, and only it.
    await page.keyboard.press('Meta+Shift+i');
    await page.getByRole('menu').waitFor();
    await page.keyboard.press('Escape');
    await expect.poll(() => page.getByRole('menu').count()).toBe(0);
    expect(await card.count()).toBe(1);
    // Find.
    await page.keyboard.press('Meta+f');
    const find = page.getByRole('textbox', { name: 'Find in conversation' });
    await find.waitFor();
    await find.press('Escape');
    await expect.poll(() => find.count()).toBe(0);
    expect(await card.count()).toBe(1);
    // "Tell Koda what to do instead": Esc leaves the box, and a second one,
    // with focus on nothing, stops.
    await card.getByRole('textbox', { name: 'What Koda should do instead' }).press('Escape');
    await card.getByRole('button', { name: /Yes, delete/ }).waitFor();
    expect(await card.count()).toBe(1);
    await page.keyboard.press('Escape');
    await expect.poll(() => card.count(), { timeout: 30_000 }).toBe(0);
    expect(existsSync(notes)).toBe(true);
  });

  it("answers Esc in a card's own pane only, in split view", async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([{ text: 'Alpha answer.' }, { tool: 'Bash', args: { command: 'rm -f notes.txt' } }, { text: 'Removed it.' }]);
    useModel(home, model);
    const project = path.join(home, 'project');
    mkdirSync(project);
    writeFileSync(path.join(project, 'notes.txt'), 'keep me\n');
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New thread' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    const ask = async (prompt: string) => {
      await page.getByRole('button', { name: 'New thread' }).click();
      await expect.poll(() => page.getByTestId('agent-message').count()).toBe(0);
      const box = page.getByRole('textbox', { name: 'Prompt' });
      await box.fill(prompt);
      await box.press('Enter');
    };
    await ask('Alpha question');
    await page.getByTestId('agent-message').filter({ hasText: 'Alpha answer.' }).waitFor({ timeout: 30_000 });
    await ask('Remove the notes');
    const panes = page.getByTestId('pane');
    const card = panes.nth(0).getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    await page.getByRole('navigation').getByRole('button', { name: /Alpha question/ }).click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Open in split view' }).click();
    await expect.poll(() => panes.count()).toBe(2);
    await panes.nth(1).getByTestId('agent-message').filter({ hasText: 'Alpha answer.' }).waitFor({ timeout: 30_000 });
    // Esc in the other pane's prompt box isn't the card's.
    await panes.nth(1).getByRole('textbox', { name: 'Prompt' }).press('Escape');
    await page.waitForTimeout(500);
    expect(await card.count()).toBe(1);
    // In its own pane it is.
    await panes.nth(0).getByRole('textbox', { name: 'Prompt' }).press('Escape');
    await expect.poll(() => card.count(), { timeout: 30_000 }).toBe(0);
    expect(existsSync(path.join(project, 'notes.txt'))).toBe(true);
  });

  it("answers the model's question with a choice", async () => {
    const { page } = await turn(
      [
        {
          tool: 'AskUser',
          args: {
            question: 'Which color?',
            options: [
              { label: 'red (Recommended)', description: 'Matches the door.' },
              { label: 'blue', description: 'Matches the roof.' },
            ],
          },
        },
        { text: 'Blue it is.' },
      ],
      'Paint it',
    );
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    expect(await card.textContent()).toContain('Which color?');
    expect(await page.getByTestId('working').textContent()).toContain('Waiting for your answer');
    // A lettered choice per row with what it means, as Claude Code asks, the recommended one marked.
    expect(await card.textContent()).toContain('Needs your input');
    expect(await card.getByRole('button', { name: /^red/ }).textContent()).toBe('AredRecommendedMatches the door.');
    expect(await card.getByRole('button', { name: /^red/ }).getAttribute('aria-current')).toBe('true');
    expect(await card.getByRole('button', { name: /^blue/ }).getAttribute('aria-current')).toBeNull();
    // A click answers.
    await card.getByRole('button', { name: /^blue/ }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Blue it is.' }).waitFor({ timeout: 30_000 });
    expect(model!.bodies().at(-1)).toContain('blue');
  });

  it('takes the recommended choice with Cmd+Enter', async () => {
    const { page } = await turn(
      [{ tool: 'AskUser', args: { question: 'Which color?', options: ['red (Recommended)', 'blue'] } }, { text: 'Red it is.' }],
      'Paint it',
    );
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    await page.keyboard.press('Meta+Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Red it is.' }).waitFor({ timeout: 30_000 });
    expect(model!.bodies().at(-1)).toContain('red (Recommended)');
  });

  it('goes on without an answer after Skip', async () => {
    const { page } = await turn([{ tool: 'AskUser', args: { question: 'Which color?', options: ['red', 'blue'] } }, { text: 'I pick one.' }], 'Paint it');
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    await card.getByRole('button', { name: 'Skip' }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'I pick one.' }).waitFor({ timeout: 30_000 });
    expect(await card.count()).toBe(0);
    expect(model!.bodies().at(-1)).toContain('User did not provide an answer.');
  });

  it('shows what a sub-agent that asks is doing', async () => {
    const { page, notes } = await turn(
      [
        { tool: 'InvokeAgent', args: { agent_name: 'task', prompt: 'Clean the project up.' } },
        // The sub-agent.
        { tool: 'Bash', args: { command: 'rm -f notes.txt' } },
        { text: 'Left it.' },
        // The thread again.
        { text: 'The notes stay.' },
      ],
      'Ask a sub-agent to clean up',
    );
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    expect(await card.textContent()).toContain('task asks');
    await card.getByRole('button', { name: 'View agent' }).click();
    const pane = page.getByTestId('sub-agent-pane');
    await pane.waitFor({ timeout: 30_000 });
    await expect.poll(() => pane.getByTestId('user-message').textContent(), { timeout: 30_000 }).toContain('Clean the project up.');
    // Looking answers nothing.
    expect(await card.count()).toBe(1);
    await card.getByRole('button', { name: /^.?No/ }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'The notes stay.' }).waitFor({ timeout: 30_000 });
    expect(existsSync(notes)).toBe(true);
  });

  it("doesn't take a double click for the next question's answer", async () => {
    const ask = (question: string) => ({ tool: 'AskUser', args: { question, options: ['red', 'blue'] } });
    const { page } = await turn([ask('First?'), ask('Second?'), { text: 'Done.' }], 'Paint it');
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    const at = (await card.getByRole('button', { name: 'blue' }).boundingBox())!;
    const [x, y] = [at.x + 40, at.y + at.height / 2];
    await page.mouse.click(x, y);
    await card.filter({ hasText: 'Second?' }).waitFor({ timeout: 30_000 });
    // The double click's second press, on what is there now.
    await page.mouse.down({ clickCount: 2 });
    await page.mouse.up({ clickCount: 2 });
    await page.waitForTimeout(500);
    expect(await card.textContent()).toContain('Second?');
    await card.getByRole('button', { name: 'red' }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Done.' }).waitFor({ timeout: 30_000 });
  });

  it("doesn't take a double click or a held key for the next approval's answer", async () => {
    const remove = (file: string) => ({ tool: 'Bash', args: { command: `rm -f ${file}` } });
    const { page, notes } = await turn([remove('other.txt'), remove('notes.txt'), { text: 'Done.' }], 'Clean up');
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    const at = (await card.getByRole('button', { name: /Yes, delete/ }).boundingBox())!;
    const [x, y] = [at.x + 40, at.y + at.height / 2];
    await page.mouse.click(x, y);
    await card.filter({ hasText: 'notes.txt' }).waitFor({ timeout: 30_000 });
    await page.mouse.down({ clickCount: 2 });
    await page.mouse.up({ clickCount: 2 });
    await page.evaluate(() => document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', repeat: true, bubbles: true })));
    await page.waitForTimeout(500);
    expect(await card.textContent()).toContain('notes.txt');
    expect(existsSync(notes)).toBe(true);
    await card.getByRole('button', { name: /^.?No/ }).click();
    await page.getByTestId('agent-message').filter({ hasText: 'Done.' }).waitFor({ timeout: 30_000 });
    expect(existsSync(notes)).toBe(true);
  });

  it('takes an answer typed in its place, and a letter only outside a text box', async () => {
    const question = { tool: 'AskUser', args: { question: 'Which color?', options: ['red', 'blue'] } };
    const { page } = await turn([question, { ...question }, { text: 'Done.' }], 'Paint it');
    const card = page.getByTestId('request');
    await card.waitFor({ timeout: 30_000 });
    // In the prompt box a letter is text.
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.press('b');
    expect(await box.inputValue()).toBe('b');
    await box.fill('');
    await card.getByRole('textbox', { name: 'Your answer' }).fill('blue-green');
    await card.getByRole('textbox', { name: 'Your answer' }).press('Enter');
    await expect.poll(() => model!.bodies().length, { timeout: 30_000 }).toBeGreaterThan(1);
    expect(model!.bodies().at(-1)).toContain('blue-green');
    // Asked again: with the keyboard on the card, B is the second choice.
    await expect.poll(() => card.getByRole('textbox', { name: 'Your answer' }).inputValue(), { timeout: 30_000 }).toBe('');
    // C is the box to type in.
    await card.getByRole('button', { name: 'red' }).focus();
    await page.keyboard.press('c');
    expect(await card.getByRole('textbox', { name: 'Your answer' }).evaluate((el) => el === document.activeElement)).toBe(true);
    await card.getByRole('button', { name: 'red' }).focus();
    await page.keyboard.press('b');
    await page.getByTestId('agent-message').filter({ hasText: 'Done.' }).waitFor({ timeout: 30_000 });
    expect(model!.bodies().at(-1)).toMatch(/blue(?!-green)/);
  });
});
