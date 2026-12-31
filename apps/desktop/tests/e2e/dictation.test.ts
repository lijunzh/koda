// Dictating a prompt, in the app: Chromium's own fake microphone gives the
// sound (no test opens a real one) and a stand-in for `koda-dictation`
// (`tests/fake-recognizer.mjs`) the words, so what is tested is the box, the
// keys and the way from the page over Koda's server to the program and back.
import { createHash } from 'node:crypto';
import { createServer, type Server } from 'node:http';
import { existsSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import type { ElectronApplication, Page } from 'playwright-core';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { holdRequests, koda, type OpenApp, openApp, shutDown } from './app';
import { gate, type Model, type Reply, scriptedModel, useModel } from './model';

let open: OpenApp | undefined;
let model: Model | undefined;
const homes: string[] = [];
let download: Server | undefined;

afterEach(async () => {
  await shutDown(open, homes.splice(0));
  open = undefined;
  download?.closeAllConnections();
  download?.close();
  download = undefined;
  model?.close();
  model = undefined;
});

/** What the recognizer says to one dictation; see `tests/fake-recognizer.mjs`. */
interface Said {
  partials?: Array<[string, string]>;
  final: string;
  /** The final text waits until this file is in the test's home. */
  hold?: string;
  /** The recognizer ends in place of the final text. */
  fail?: boolean;
}

const long = { timeout: 30_000 };

/** The app on the New thread page, with a recognizer that says `said`, one for each dictation; or without dictation. `from` has its model yet to be downloaded there. */
async function start(replies: Reply[], said: Said[] | null, from?: { url: string; text: string }) {
  const home = scratch();
  homes.push(home);
  model = await scriptedModel(replies);
  useModel(home, model);
  const project = path.join(home, 'project');
  mkdirSync(project);
  writeFileSync(path.join(project, 'notes.txt'), 'keep me\n');
  // What the server would have downloaded, and what the stand-in reads and writes beside it.
  const place = path.join(home, 'koda/dictation');
  const files = ['detector', 'model'].map((name) => ({ name, url: 'http://127.0.0.1:9/', size: 1, sha256: '' }));
  if (from) Object.assign(files[1], { url: from.url, size: from.text.length, sha256: createHash('sha256').update(from.text).digest('hex') });
  const heardIn = path.join(place, 'model.heard');
  mkdirSync(place);
  for (const { name } of from ? files.slice(0, 1) : files) writeFileSync(path.join(place, name), '.');
  writeFileSync(path.join(place, 'model.script'), JSON.stringify((said ?? []).map((one) => (one.hold ? { ...one, hold: path.join(home, one.hold) } : one))));
  const recognizer = {
    KODA_DICTATION_PROGRAM: path.join(__dirname, '../fake-recognizer.mjs'),
    KODA_DICTATION_FILES: JSON.stringify(files),
  };
  open = await openApp(home, said ? recognizer : { KODA_DICTATION_PROGRAM: '' }, ['--use-fake-device-for-media-stream']);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New thread' }).waitFor(long);
  await app.evaluate(({ dialog }, picked) => {
    dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
  }, realpathSync(project));
  await page.getByRole('button', { name: 'New thread' }).click();
  /** What the recognizer was sent. */
  const heard = (): Array<{ id: number; type: string; bytes?: number; names?: string[]; project?: string }> =>
    existsSync(heardIn) ? readFileSync(heardIn, 'utf8').trim().split('\n').map((line) => JSON.parse(line)) : [];
  return { app, page, model, heard, home, notes: path.join(project, 'notes.txt') };
}

const parts = (page: Page) => ({
  box: page.getByRole('textbox', { name: 'Prompt', exact: true }),
  microphone: page.getByRole('button', { name: 'Dictate' }),
  row: page.getByTestId('dictating'),
  words: page.getByTestId('dictated'),
  end: page.getByRole('button', { name: 'Stop dictation' }),
  stop: page.getByRole('button', { name: 'Stop', exact: true }),
  send: page.getByRole('button', { name: 'Send', exact: true }),
  reply: (text: string) => page.getByTestId('agent-message').filter({ hasText: text }),
  asked: (text: string) => page.getByTestId('user-message').filter({ hasText: text }),
});

/** What the app asks the server from now on, of prompts: each one's method and first part. */
async function prompts(app: ElectronApplication) {
  await app.evaluate(() => {
    const g = globalThis as unknown as { kodaTestConnection: { request(method: string, params: unknown): Promise<unknown> }; kodaPrompts: unknown[] };
    const real = g.kodaTestConnection.request.bind(g.kodaTestConnection);
    g.kodaPrompts = [];
    g.kodaTestConnection.request = (method, params) => {
      if (method === 'turn/start' || method === 'turn/steer') g.kodaPrompts.push([method, (params as { input: unknown[] }).input[0]]);
      return real(method, params);
    };
  });
  return () => app.evaluate(() => (globalThis as unknown as { kodaPrompts: unknown[] }).kodaPrompts);
}

/** Send `prompt` typed. */
async function ask(page: Page, prompt: string) {
  const { box } = parts(page);
  await box.fill(prompt);
  await box.press('Enter');
}

describe.skipIf(!koda)('dictation', () => {
  it('has no microphone, no key and no permission while the app has no recognizer', async () => {
    const { page } = await start([], null);
    const { box, microphone, row } = parts(page);
    const status = () => page.evaluate(async () => (await (window as unknown as { koda: { status(): Promise<{ state: string }> } }).koda.status()).state);
    await expect.poll(status, long).toBe('connected');
    const offered = () => page.evaluate(async () => (await (window as unknown as { koda: { dictationState(): Promise<{ supported: boolean } | null> } }).koda.dictationState())?.supported);
    await expect.poll(offered, long).toBe(false);
    await box.fill('typed');
    await page.keyboard.press('Meta+d');
    expect(await microphone.count()).toBe(0);
    expect(await row.count()).toBe(0);
    expect(await page.evaluate(() => navigator.mediaDevices.getUserMedia({ audio: true }).then(() => 'open', (e: Error) => e.name))).toBe('NotAllowedError');
    expect(await page.evaluate(() => navigator.permissions.query({ name: 'microphone' }).then((may) => may.state))).toBe('denied');
  });

  it('starts and ends with the button or Command+D, and leaves the words in the box to change and send', async () => {
    const { page, model, heard } = await start(
      [{ text: 'It rounds down.' }],
      [{ partials: [['Open forecast.ts', 'and chuck']], final: 'Open forecast.ts and check it.' }, { partials: [['Then', '']], final: 'Then tell me.' }],
    );
    const { box, microphone, row, words, end, send, reply, asked } = parts(page);

    await page.evaluate(() => {
      const devices = navigator.mediaDevices;
      const real = devices.getUserMedia.bind(devices);
      const g = globalThis as unknown as { kodaTracks: MediaStreamTrack[] };
      g.kodaTracks = [];
      devices.getUserMedia = async (wanted) => {
        const stream = await real(wanted);
        g.kodaTracks.push(...stream.getTracks());
        return stream;
      };
    });
    const tracks = () => page.evaluate(() => (globalThis as unknown as { kodaTracks: MediaStreamTrack[] }).kodaTracks.map((track) => track.readyState));
    await microphone.click();
    await row.waitFor(long);
    // The words come with the first sound: gray ones may still change.
    await words.getByText('and chuck').waitFor(long);
    expect(await words.textContent()).toBe('Open forecast.ts and chuck');
    expect(await words.locator('.guess').textContent()).toBe('and chuck');
    // The box says how to end it, and that the sound goes nowhere.
    await page.getByText('⌘D to stop dictating, Esc to cancel. Audio stays on this Mac.').waitFor(long);
    // The fake microphone beeps: the line moves.
    await expect.poll(() => page.getByTestId('levels').locator('.loud').count(), long).toBeGreaterThan(0);
    // Reached with Tab, Enter presses it, and doesn't send.
    await end.press('Enter');
    await expect.poll(() => box.inputValue(), long).toBe('Open forecast.ts and check it.');
    expect(await row.count()).toBe(0);
    expect(model.calls()).toBe(0);
    // The microphone is off.
    expect(await tracks()).toEqual(['ended']);

    // The cursor is behind the words, so more can be typed or said there.
    await page.keyboard.type(' ');
    await page.keyboard.press('Meta+d');
    await words.getByText('Then').waitFor(long);
    expect(await words.textContent()).toBe('Open forecast.ts and check it. Then');
    await page.keyboard.press('Meta+d');
    await expect.poll(() => box.inputValue(), long).toBe('Open forecast.ts and check it. Then tell me.');
    await page.keyboard.press('Backspace');
    await page.keyboard.type(' why.');
    await send.click();
    await reply('It rounds down.').waitFor(long);
    await asked('Open forecast.ts and check it. Then tell me why.').waitFor(long);

    // Every sample went to the recognizer before it was told the end.
    const first = heard().filter((h) => h.id === 1);
    expect(first[0].type).toBe('start');
    expect(first.at(-1)!.type).toBe('finish');
    expect(first.filter((h) => h.type === 'audio').length).toBe(first.length - 2);
    expect(first.reduce((sum, h) => sum + (h.bytes ?? 0), 0)).toBeGreaterThan(3200);
  });

  it('sends with Enter while it listens, cancels with Esc, and ends with a key typed', async () => {
    const { page, model } = await start(
      [{ text: 'Hello back.' }, { text: 'Never mind.' }],
      [
        { partials: [['Say', 'hello']], final: 'Say hello.' },
        { partials: [['Read', 'this']], final: 'Read this.' },
        { partials: [['Wrong', 'words']], final: 'Wrong words.' },
        { partials: [['Run the', 'tests']], final: 'Run the tests' },
      ],
    );
    const { box, microphone, row, words, reply, asked } = parts(page);
    // A new thread starts with what was said.
    await microphone.click();
    await words.getByText('hello').waitFor(long);
    await page.keyboard.press('Enter');
    await reply('Hello back.').waitFor(long);
    await asked('Say hello.').waitFor(long);
    await expect.poll(() => box.inputValue(), long).toBe('');

    // The rewind list, open, makes way for it.
    await box.fill('/rewind');
    await page.keyboard.press('Enter');
    await page.getByRole('dialog').waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('this').waitFor(long);
    expect(await page.getByRole('dialog').count()).toBe(0);
    await page.keyboard.press('Escape');
    await row.waitFor({ state: 'detached', ...long });

    await box.fill('mine');
    await page.keyboard.press('Meta+d');
    await words.getByText('words').waitFor(long);
    // A menu open over it takes the first Esc.
    await page.getByRole('button', { name: 'Mode', exact: true }).click();
    await page.getByRole('menu').waitFor(long);
    await page.keyboard.press('Escape');
    await page.getByRole('menu').waitFor({ state: 'detached', ...long });
    expect(await row.count()).toBe(1);
    await page.keyboard.press('Escape');
    await row.waitFor({ state: 'detached', ...long });
    expect(await box.inputValue()).toBe('mine');
    // The press that cancelled wasn't the first of the two that open Rewind.
    await box.fill('');
    await page.keyboard.press('Escape');
    expect(await page.getByRole('dialog').count()).toBe(0);

    await page.keyboard.press('Meta+d');
    await words.getByText('tests').waitFor(long);
    // Option types too, on some keyboards.
    await page.keyboard.press('Alt+a');
    await page.keyboard.type('gain, now');
    await expect.poll(() => box.inputValue(), long).toBe('Run the tests again, now');
    expect(model.calls()).toBe(1);
  });

  it('leaves a running turn alone: one square, Esc twice, and Enter adds to it', async () => {
    const first = gate();
    const second = gate();
    const { page, model } = await start(
      [{ text: 'First answer.', after: first }, { text: 'Second answer.' }, { text: 'Never said.', after: second }],
      [
        { partials: [['Also', 'the sign-in']], final: 'Also the sign-in tests.' },
        { partials: [['Later', '']], final: 'Later.' },
        { partials: [['Stop', '']], final: 'Stop.' },
      ],
    );
    const { box, microphone, row, words, end, stop, reply } = parts(page);
    await ask(page, 'Run the tests');
    await stop.waitFor(long);
    await microphone.click();
    await words.getByText('the sign-in').waitFor(long);
    // The turn's own Stop has stepped aside.
    expect(await stop.count()).toBe(0);
    expect(await end.count()).toBe(1);
    await page.getByText('Koda keeps working while you talk. ⌘D to stop dictating, Esc to cancel it.').waitFor(long);
    await page.keyboard.press('Enter');
    await page.getByTestId('steers-waiting').getByText('Also the sign-in tests.').waitFor(long);
    // ⌘↩ holds it for after the turn, as it does what is typed.
    await page.keyboard.press('Meta+d');
    await words.getByText('Later').waitFor(long);
    await page.keyboard.press('Meta+Enter');
    await page.getByTestId('queued').getByText('Later.').waitFor(long);
    first.open();
    await reply('Second answer.').waitFor(long);

    // The queued prompt runs now. The first Esc ends the dictation, the second the turn.
    await expect.poll(() => model.calls(), long).toBe(3);
    await stop.waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('Stop').waitFor(long);
    await page.keyboard.press('Escape');
    await row.waitFor({ state: 'detached', ...long });
    expect(await page.getByTestId('working').count()).toBe(1);
    expect(await box.inputValue()).toBe('');
    await page.keyboard.press('Escape');
    await page.getByTestId('working').waitFor({ state: 'detached', ...long });
    second.open();
  });

  it("takes Esc before a card, whose answer a dictated Enter isn't", async () => {
    const yes = { partials: [['Yes', '']] as Array<[string, string]>, final: 'Yes.' };
    const { app, page, notes } = await start([{ tool: 'Bash', args: { command: 'rm -f notes.txt' } }, { text: 'Left it.' }], [yes, yes, yes]);
    // What the page answers the server.
    await app.evaluate(() => {
      const g = globalThis as unknown as { kodaTestConnection: { respond(id: unknown, result: unknown): void }; kodaAnswers: unknown[] };
      const real = g.kodaTestConnection.respond.bind(g.kodaTestConnection);
      g.kodaAnswers = [];
      g.kodaTestConnection.respond = (id, result) => {
        g.kodaAnswers.push(result);
        real(id, result);
      };
    });
    const answers = () => app.evaluate(() => (globalThis as unknown as { kodaAnswers: unknown[] }).kodaAnswers);
    const { row, words } = parts(page);
    await ask(page, 'Remove the notes');
    const card = page.getByTestId('request');
    await card.waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('Yes').waitFor(long);
    await page.keyboard.press('Escape');
    await row.waitFor({ state: 'detached', ...long });
    expect(await card.count()).toBe(1);
    expect(existsSync(notes)).toBe(true);
    // Nor does it reach the card with the focus on nothing.
    await page.keyboard.press('Meta+d');
    await words.getByText('Yes').waitFor(long);
    await page.evaluate(() => (document.activeElement as HTMLElement).blur());
    await page.keyboard.press('Escape');
    await row.waitFor({ state: 'detached', ...long });
    // A whole dictation later, no answer has gone.
    await page.keyboard.press('Meta+d');
    await words.getByText('Yes').waitFor(long);
    await page.keyboard.press('Escape');
    await row.waitFor({ state: 'detached', ...long });
    expect(await answers()).toEqual([]);
    expect(await card.count()).toBe(1);
    // The next Esc is the card's.
    await page.keyboard.press('Escape');
    await card.waitFor({ state: 'detached', ...long });
    expect(existsSync(notes)).toBe(true);
  });

  it('keeps the words with the thread they were said in, when another comes on screen', async () => {
    const { page, home, model } = await start(
      [{ text: 'First answer.' }, { text: 'Second answer.' }],
      [{ partials: [['For the', 'first']], final: 'For the first thread.', hold: 'HOLD' }, { partials: [['Gone', '']], final: 'Gone.' }],
    );
    const { box, words, row, reply } = parts(page);
    await ask(page, 'Alpha question');
    await reply('First answer.').waitFor(long);
    await page.getByRole('button', { name: 'New thread' }).click();
    await expect.poll(() => page.getByTestId('agent-message').count(), long).toBe(0);
    await ask(page, 'Beta question');
    await reply('Second answer.').waitFor(long);
    const list = page.getByRole('navigation');
    await list.getByRole('button', { name: /Alpha question/ }).click();
    await reply('First answer.').waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('first').waitFor(long);
    // Beta comes on screen before Alpha's last words do.
    await list.getByRole('button', { name: /Beta question/ }).click();
    await reply('Second answer.').waitFor(long);
    expect(await row.count()).toBe(0);
    writeFileSync(path.join(home, 'HOLD'), '');
    expect(await box.inputValue()).toBe('');
    await list.getByRole('button', { name: /Alpha question/ }).click();
    await reply('First answer.').waitFor(long);
    await expect.poll(() => box.inputValue(), long).toBe('For the first thread.');
    expect(model.calls()).toBe(2);

    // What was said on the New thread page goes with the page, as what is typed there does.
    await page.getByRole('button', { name: 'New thread' }).click();
    await page.getByTestId('new-thread').waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('Gone').waitFor(long);
    await list.getByRole('button', { name: /Beta question/ }).click();
    await reply('Second answer.').waitFor(long);
    expect(await row.count()).toBe(0);
    expect(await box.inputValue()).toBe('');
  });

  it("leaves another thread's last words alone: Esc and Command+D are this one's", async () => {
    const held = gate();
    const { page, home } = await start(
      [{ text: 'First answer.' }, { text: 'Never said.', after: held }],
      [{ partials: [['For', 'alpha']], final: 'For alpha.', hold: 'HOLD' }, { partials: [['For', 'beta']], final: 'For beta.' }],
    );
    const { box, words, row, reply, stop } = parts(page);
    await ask(page, 'Alpha question');
    await reply('First answer.').waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('alpha').waitFor(long);
    await page.getByRole('button', { name: 'New thread' }).click();
    await page.getByTestId('new-thread').waitFor(long);
    await ask(page, 'Beta question');
    await stop.waitFor(long);
    // Alpha's words are still coming: Command+D starts here, Esc cancels that, and the next stops this turn.
    await page.keyboard.press('Meta+d');
    await words.getByText('beta').waitFor(long);
    await page.keyboard.press('Escape');
    await row.waitFor({ state: 'detached', ...long });
    await page.keyboard.press('Escape');
    await page.getByTestId('working').waitFor({ state: 'detached', ...long });
    writeFileSync(path.join(home, 'HOLD'), '');
    await page.getByRole('navigation').getByRole('button', { name: /Alpha question/ }).click();
    await reply('First answer.').waitFor(long);
    await expect.poll(() => box.inputValue(), long).toBe('For alpha.');
    held.open();
  });

  it('sends once however often Send is pressed, and marks as typed only words that showed', async () => {
    const { app, page, home } = await start(
      [{ text: 'First answer.' }, { text: 'Second answer.' }, { text: 'Third answer.' }],
      [
        { partials: [['say', 'hello']], final: 'Say hello.', hold: 'HOLD' },
        { partials: [['open https', 'example com']], final: 'Open https://example.com.' },
        { partials: [['open https', 'example com']], final: 'Open https://example.com.' },
      ],
    );
    const { box, words, row, reply, send } = parts(page);
    const sent = await prompts(app);
    await ask(page, 'Hello?');
    await reply('First answer.').waitFor(long);
    await send.waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('hello').waitFor(long);
    await send.dblclick();
    await page.keyboard.press('Enter');
    // For the next prompt: this one is on its way.
    await page.keyboard.type('and ');
    writeFileSync(path.join(home, 'HOLD'), '');
    await reply('Second answer.').waitFor(long);
    expect(await box.inputValue()).toBe('and ');
    await box.fill('');
    await page.keyboard.press('Meta+d');
    await words.getByText('example').waitFor(long);
    await page.keyboard.press('Enter');
    await reply('Third answer.').waitFor(long);
    expect(await sent()).toEqual([
      ['turn/start', { type: 'text', text: 'Hello?', typed: true }],
      ['turn/start', { type: 'text', text: 'Say hello.', typed: true, dictated: true }],
      ['turn/start', { type: 'text', text: 'Open https://example.com.', dictated: true }],
    ]);

    // A command nobody saw as it is doesn't run: it stays, to be read and sent.
    await box.fill('/plan ');
    await page.keyboard.press('Meta+d');
    await words.getByText('example').waitFor(long);
    await page.keyboard.press('Enter');
    await row.waitFor({ state: 'detached', ...long });
    expect(await box.inputValue()).toBe('/plan Open https://example.com.');
    expect(await sent()).toHaveLength(3);
  });

  it('sends what ⌘↩ held when the turn ended before its last words came', async () => {
    const turn = gate();
    const { page, home } = await start([{ text: 'First answer.', after: turn }, { text: 'Second answer.' }], [{ partials: [['Later', '']], final: 'Later.', hold: 'HOLD' }]);
    const { words, reply, stop } = parts(page);
    await ask(page, 'Hello?');
    await stop.waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('Later').waitFor(long);
    await page.keyboard.press('Meta+Enter');
    turn.open();
    await reply('First answer.').waitFor(long);
    await page.getByTestId('working').waitFor({ state: 'detached', ...long });
    writeFileSync(path.join(home, 'HOLD'), '');
    await reply('Second answer.').waitFor(long);
    expect(await page.getByTestId('queued').count()).toBe(0);
  });

  it('says why it stopped by itself, and keeps the words unsent', async () => {
    const { page, model } = await start([], [{ final: '' }, { partials: [['Delete the', 'old']], final: '', fail: true }, { partials: [['Again', '']], final: 'Again.' }]);
    const { box, microphone, row, words } = parts(page);
    const failed = page.getByText('Dictation stopped working. Your words so far are kept.');
    await box.fill('mine');
    await microphone.click();
    await expect.poll(() => page.getByTestId('levels').locator('.loud').count(), long).toBeGreaterThan(0);
    await page.keyboard.press('Meta+d');
    await page.getByText("Didn't hear any words.").waitFor(long);
    expect(await box.inputValue()).toBe('mine');
    // Read by the time the box is typed in.
    await box.fill('');
    expect(await page.getByText("Didn't hear any words.").count()).toBe(0);

    // It fails after Enter: more may have been said than showed, so nothing is sent.
    await microphone.click();
    await words.getByText('old').waitFor(long);
    await page.keyboard.press('Enter');
    await failed.waitFor(long);
    expect(await row.count()).toBe(0);
    expect(await box.inputValue()).toBe('Delete the old');
    expect(model.calls()).toBe(0);
    // The next one has a recognizer of its own.
    await microphone.click();
    await row.waitFor(long);
    expect(await failed.count()).toBe(0);
    await page.keyboard.press('Escape');
    expect(await box.inputValue()).toBe('Delete the old');
  });

  it('sends what was said, not the answer the model offers', async () => {
    const offered = { tool: 'WrapUp', args: { recap: 'It is fixed.', ask: 'Commit it?', answers: ['Yes, commit', 'Not yet'] } };
    const { app, page } = await start([offered, { text: 'Fixed.' }, { text: 'Undone.' }], [{ partials: [['No,', 'undo it']], final: 'No, undo it.' }]);
    const { words, reply, send } = parts(page);
    const sent = await prompts(app);
    await ask(page, 'Fix it');
    await page.getByTestId('next-step').waitFor(long);
    await send.waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('undo it').waitFor(long);
    await page.keyboard.press('Meta+Enter');
    await reply('Undone.').waitFor(long);
    expect((await sent()).at(-1)).toEqual(['turn/start', { type: 'text', text: 'No, undo it.', typed: true, dictated: true }]);
  });

  it('starts a new thread with what was sent, also when the page is left before the last words come', async () => {
    const unseen = { partials: [['open https', 'example com']] as Array<[string, string]>, final: 'Open https://example.com.' };
    const { app, page, home } = await start([{ text: 'First answer.' }, { text: 'Second answer.' }], [unseen, { ...unseen, hold: 'HOLD' }]);
    const { box, words, row, reply } = parts(page);
    const sent = await prompts(app);
    const opening = await holdRequests(app, 'thread/start');
    await ask(page, 'Alpha question');
    await expect.poll(() => opening.waiting(), long).toBe(1);
    await box.fill('something else');
    await opening.release();
    await reply('First answer.').waitFor(long);

    await page.getByRole('button', { name: 'New thread' }).click();
    await page.getByTestId('new-thread').waitFor(long);
    // A command nobody saw as it is stays in the box.
    await box.fill('/plan ');
    await page.keyboard.press('Meta+d');
    await words.getByText('example').waitFor(long);
    await page.keyboard.press('Enter');
    await row.waitFor({ state: 'detached', ...long });
    expect(await box.inputValue()).toBe('/plan Open https://example.com.');

    await box.fill('');
    await page.keyboard.press('Meta+d');
    await words.getByText('example').waitFor(long);
    await page.keyboard.press('Enter');
    await page.getByRole('navigation').getByRole('button', { name: /Alpha question/ }).click();
    await reply('First answer.').waitFor(long);
    writeFileSync(path.join(home, 'HOLD'), '');
    await expect.poll(sent, long).toEqual([
      ['turn/start', { type: 'text', text: 'Alpha question', typed: true }],
      ['turn/start', { type: 'text', text: 'Open https://example.com.', dictated: true }],
    ]);
    // The history has what was sent, not what the box said by then.
    const history = readFileSync(path.join(home, 'koda', 'history.jsonl'), 'utf8');
    expect(history).toContain('Alpha question');
    expect(history).toContain('Open https://example.com.');
    expect(history).not.toContain('something else');
  });

  it('queues for a thread that left the screen, whose turn ends before the last words come', async () => {
    const turn = gate();
    const { app, page, home } = await start(
      [{ text: 'First answer.', after: turn }, { text: 'Second answer.' }],
      [{ partials: [['open https', 'example com']], final: 'Open https://example.com.', hold: 'HOLD' }],
    );
    const { words, stop } = parts(page);
    const sent = await prompts(app);
    await ask(page, 'Alpha question');
    await stop.waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('example').waitFor(long);
    await page.keyboard.press('Meta+Enter');
    await page.getByRole('button', { name: 'New thread' }).click();
    await page.getByTestId('new-thread').waitFor(long);
    turn.open();
    // Its mark in the list goes as its turn ends.
    const alpha = page.getByRole('navigation').getByRole('button', { name: /Alpha question/ });
    await expect.poll(() => alpha.locator('.working').count(), long).toBe(0);
    writeFileSync(path.join(home, 'HOLD'), '');
    await expect.poll(sent, long).toEqual([
      ['turn/start', { type: 'text', text: 'Alpha question', typed: true }],
      ['turn/start', { type: 'text', text: 'Open https://example.com.', dictated: true }],
    ]);
  });

  it('ends when a popped-out pane takes the focus', async () => {
    const { app, page } = await start([{ text: 'First answer.' }], [{ partials: [['So', 'far']], final: 'So far.' }]);
    const { box, words, row, reply } = parts(page);
    await ask(page, 'Alpha question');
    await reply('First answer.').waitFor(long);
    await page.keyboard.press('Meta+j');
    await page.getByTestId('terminal-pane').locator('.xterm').waitFor(long);
    const opened = app.waitForEvent('window');
    await page.getByTestId('side-panel').getByRole('button', { name: 'Pop out Terminal' }).click();
    const terminal = await opened;
    await terminal.locator('.xterm').waitFor(long);
    await box.click();
    await page.keyboard.press('Meta+d');
    await words.getByText('far').waitFor(long);
    await terminal.locator('.xterm').click();
    await row.waitFor({ state: 'detached', ...long });
    await expect.poll(() => box.inputValue(), long).toBe('So far.');
  });

  it('takes what is typed and taken back while the last words come, and on the New thread page after Enter', async () => {
    const { app, page, home } = await start(
      [{ text: 'First answer.' }],
      [
        { partials: [['Say', 'hello']], final: 'Say hello.', hold: 'ONE' },
        { partials: [['Say', 'hello']], final: 'Say hello.', hold: 'TWO' },
      ],
    );
    const { box, words, reply, asked } = parts(page);
    await page.keyboard.press('Meta+d');
    await words.getByText('hello').waitFor(long);
    await page.keyboard.press('Meta+d');
    await page.keyboard.type('therX');
    await page.keyboard.press('Backspace');
    await page.keyboard.type('e');
    writeFileSync(path.join(home, 'ONE'), '');
    await expect.poll(() => box.inputValue(), long).toBe('Say hello. there');

    await box.fill('');
    await page.keyboard.press('Meta+d');
    await words.getByText('hello').waitFor(long);
    await page.keyboard.press('Enter');
    await page.keyboard.type('next ');
    const opening = await holdRequests(app, 'thread/start');
    writeFileSync(path.join(home, 'TWO'), '');
    await expect.poll(() => opening.waiting(), long).toBe(1);
    await page.keyboard.type('wo');
    await opening.release();
    await reply('First answer.').waitFor(long);
    // Typing goes on in the thread's box as if it were the same one.
    await page.keyboard.type('rds');
    expect(await asked('Say hello.').textContent()).toContain('Say hello.');
    expect(await box.inputValue()).toBe('next words');
  });

  it('sends what ⌘↩ held in a thread left and come back to, and never a command nobody saw', async () => {
    const turn = gate();
    const { app, page, home } = await start(
      [{ text: 'First answer.', after: turn }, { text: 'Second answer.' }],
      [{ partials: [['open https', 'example com']], final: 'Open https://example.com.' }, { partials: [['Later', '']], final: 'Later.', hold: 'HOLD' }],
    );
    const { box, words, row, reply, stop } = parts(page);
    const sent = await prompts(app);
    await ask(page, 'Alpha question');
    await stop.waitFor(long);
    await box.fill('/plan ');
    await page.keyboard.press('Meta+d');
    await words.getByText('example').waitFor(long);
    await page.keyboard.press('Meta+Enter');
    await row.waitFor({ state: 'detached', ...long });
    expect(await box.inputValue()).toBe('/plan Open https://example.com.');
    expect(await page.getByTestId('queued').count()).toBe(0);

    await box.fill('');
    await page.keyboard.press('Meta+d');
    await words.getByText('Later').waitFor(long);
    await page.keyboard.press('Meta+Enter');
    await page.getByRole('button', { name: 'New thread' }).click();
    await page.getByTestId('new-thread').waitFor(long);
    await page.getByRole('navigation').getByRole('button', { name: /Alpha question/ }).click();
    await stop.or(row).first().waitFor(long);
    turn.open();
    await reply('First answer.').waitFor(long);
    await page.getByTestId('working').waitFor({ state: 'detached', ...long });
    writeFileSync(path.join(home, 'HOLD'), '');
    await reply('Second answer.').waitFor(long);
    expect((await sent()).at(-1)).toEqual(['turn/start', { type: 'text', text: 'Later.', typed: true, dictated: true }]);
    expect(await page.getByTestId('queued').count()).toBe(0);
  });

  it('holds a prompt for after the turn also when its thread is still opening again', async () => {
    const turn = gate();
    const { app, page, home } = await start([{ text: 'First answer.', after: turn }, { text: 'Second answer.' }], [{ partials: [['Later', '']], final: 'Later.', hold: 'HOLD' }]);
    const { box, words, reply, stop } = parts(page);
    const sent = await prompts(app);
    await ask(page, 'Alpha question');
    await stop.waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('Later').waitFor(long);
    await page.keyboard.press('Meta+Enter');
    await page.keyboard.type('more');
    await page.getByRole('button', { name: 'New thread' }).click();
    await page.getByTestId('new-thread').waitFor(long);
    const opening = await holdRequests(app, 'thread/resume');
    await page.getByRole('navigation').getByRole('button', { name: /Alpha question/ }).click();
    await expect.poll(() => opening.waiting(), long).toBe(1);
    writeFileSync(path.join(home, 'HOLD'), '');
    await page.getByTestId('queued').getByText('Later.').waitFor(long);
    // What was typed since is for the next one.
    expect(await box.inputValue()).toBe('more');
    await opening.release();
    turn.open();
    await reply('Second answer.').waitFor(long);
    expect(await sent()).toEqual([
      ['turn/start', { type: 'text', text: 'Alpha question', typed: true }],
      ['turn/start', { type: 'text', text: 'Later.', typed: true, dictated: true }],
    ]);
    expect(await box.inputValue()).toBe('more');
  });

  it('drops the words of a thread that is archived before they come', async () => {
    const { app, page, home, heard } = await start([{ text: 'First answer.' }], [{ partials: [['For', 'nobody']], final: 'For nobody.', hold: 'HOLD' }]);
    const { box, words, reply } = parts(page);
    await ask(page, 'Alpha question');
    await reply('First answer.').waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('nobody').waitFor(long);
    await page.getByRole('button', { name: 'New thread' }).click();
    await page.getByTestId('new-thread').waitFor(long);
    const ask$ = (method: string, params: object) =>
      app.evaluate((_electron, [m, p]) => (globalThis as unknown as { kodaTestConnection: { request(method: string, params: unknown): Promise<unknown> } }).kodaTestConnection.request(m as string, p), [method, params] as const);
    const { data } = (await ask$('thread/list', {})) as { data: Array<{ id: string }> };
    await ask$('thread/archive', { threadId: data[0].id });
    await expect.poll(() => heard().at(-1)?.type, long).toBe('cancel');
    writeFileSync(path.join(home, 'HOLD'), '');
    await ask$('thread/unarchive', { threadId: data[0].id });
    await page.getByRole('navigation').getByRole('button', { name: /Alpha question/ }).click();
    await reply('First answer.').waitFor(long);
    expect(await box.inputValue()).toBe('');
  });

  it('ends when the focus goes to another field, which has its own Esc, and keeps the newest words in sight', async () => {
    const { page, home } = await start([{ text: 'First answer.' }], [{ partials: [['word '.repeat(300).trim(), 'newest']], final: 'Kept.', hold: 'HOLD' }]);
    const { box, words, row, reply } = parts(page);
    await ask(page, 'Alpha question');
    await reply('First answer.').waitFor(long);
    await page.keyboard.press('Meta+d');
    await words.getByText('newest').waitFor(long);
    const below = await words.evaluate((el) => el.scrollHeight - el.clientHeight - el.scrollTop);
    expect(below).toBeLessThan(10);
    await page.keyboard.press('Meta+f');
    const find = page.getByRole('textbox', { name: /Find/ });
    await find.waitFor(long);
    await page.keyboard.press('Escape');
    await find.waitFor({ state: 'detached', ...long });
    writeFileSync(path.join(home, 'HOLD'), '');
    await expect.poll(() => box.inputValue(), long).toBe('Kept.');
    expect(await row.count()).toBe(0);
  });

  it('waits with its thread while that opens, and takes the prompt back when more is said or typed', async () => {
    const { app, page, home, heard } = await start(
      [{ text: 'First answer.' }, { text: 'Side answer.' }],
      [
        { partials: [['and', 'more']], final: 'and more' },
        { partials: [['Go', 'now']], final: 'Go now.', hold: 'HOLD' },
        { partials: [['open https', 'example com']], final: 'Open https://example.com.' },
      ],
    );
    const { box, reply } = parts(page);
    const sent = await prompts(app);
    await ask(page, 'Hello?');
    await reply('First answer.').waitFor(long);
    const opening = await holdRequests(app, 'thread/fork');
    await box.click();
    await page.keyboard.press('Meta+;');
    const side = page.getByTestId('side-chat');
    const asks = page.getByRole('textbox', { name: 'Side chat prompt' });
    const words = side.getByTestId('dictated');
    const pending = side.getByTestId('send-pending');
    const dictate = side.getByRole('button', { name: 'Dictate' });
    await asks.fill('One');
    await asks.press('Enter');
    await pending.waitFor(long);
    await dictate.click();
    await words.getByText('more').waitFor(long);
    expect(await pending.count()).toBe(0);
    await page.keyboard.press('Meta+d');
    await expect.poll(() => asks.inputValue(), long).toBe('One and more');
    expect(await pending.count()).toBe(0);

    await asks.fill('');
    await dictate.click();
    await words.getByText('now').waitFor(long);
    await page.keyboard.press('Enter');
    await page.keyboard.type('or later');
    writeFileSync(path.join(home, 'HOLD'), '');
    await expect.poll(() => asks.inputValue(), long).toBe('Go now. or later');
    expect(await pending.count()).toBe(0);

    await asks.fill('');
    await dictate.click();
    await words.getByText('example').waitFor(long);
    await page.keyboard.press('Enter');
    await pending.waitFor(long);
    await opening.release();
    await side.getByTestId('agent-message').filter({ hasText: 'Side answer.' }).waitFor(long);
    const [, ...asked] = (await sent()) as Array<[string, { text: string; typed?: boolean; dictated?: boolean }]>;
    expect(asked).toHaveLength(1);
    expect(asked[0][1].text).toContain('Open https://example.com.');
    expect(asked[0][1].typed).toBeUndefined();
    expect(asked[0][1].dictated).toBe(true);
    // Each was about the thread's folder.
    const starts = heard().filter((h) => h.type === 'start');
    expect(starts.map((h) => h.names)).toEqual([['project'], ['project'], ['project']]);
  });

  it('goes on in a side chat that opens meanwhile, and ends when it is hidden', async () => {
    const { app, page, heard } = await start(
      [{ text: 'First answer.' }, { text: 'Side answer.' }],
      [{ partials: [['open https', 'example com']], final: 'Open https://example.com.' }, { partials: [['Still', 'here']], final: 'Still here.' }],
    );
    const { box, reply, row } = parts(page);
    const sent = await prompts(app);
    await ask(page, 'Hello?');
    await reply('First answer.').waitFor(long);
    const opening = await holdRequests(app, 'thread/fork');
    await box.click();
    await page.keyboard.press('Meta+;');
    const side = page.getByTestId('side-chat');
    await side.getByRole('button', { name: 'Dictate' }).click();
    await side.getByTestId('dictated').getByText('example').waitFor(long);
    await opening.release();
    await side.getByText('No messages yet').waitFor(long);
    expect(await side.getByTestId('dictated').textContent()).toBe('open https example com');
    await page.keyboard.press('Enter');
    await side.getByTestId('agent-message').filter({ hasText: 'Side answer.' }).waitFor(long);
    // Not seen as they were sent, so not marked, also behind the side chat's boundary.
    const [, asked] = (await sent()) as Array<[string, { text: string; typed?: boolean; dictated?: boolean }]>;
    expect(asked[1].text).toContain('Open https://example.com.');
    expect(asked[1].typed).toBeUndefined();
    expect(asked[1].dictated).toBe(true);

    await side.getByRole('button', { name: 'Dictate' }).click();
    await side.getByTestId('dictated').getByText('here').waitFor(long);
    await page.keyboard.press('Meta+.');
    await expect.poll(() => heard().at(-1)?.type, long).toBe('finish');
    await page.keyboard.press('Meta+.');
    expect(await row.count()).toBe(0);
    await expect.poll(() => page.getByRole('textbox', { name: 'Side chat prompt' }).inputValue(), long).toBe('Still here.');
  });

  it('listens in one box at a time, the side chat one of them', async () => {
    const { page, model } = await start(
      [{ text: 'First answer.' }, { text: 'Side answer.' }],
      [{ partials: [['Main', 'words']], final: 'Main words.' }, { partials: [['How many', '']], final: 'How many retries?' }],
    );
    const { box, row, words, reply } = parts(page);
    await ask(page, 'Where are the retries?');
    await reply('First answer.').waitFor(long);
    await box.click();
    await page.keyboard.press('Meta+;');
    const side = page.getByTestId('side-chat');
    const asks = page.getByRole('textbox', { name: 'Side chat prompt' });
    await side.getByText('No messages yet').waitFor(long);
    // Pressed in the thread's box, it is the thread's; then in the side chat's, its own.
    await box.click();
    await page.keyboard.press('Meta+d');
    await words.getByText('words').waitFor(long);
    expect(await side.getByTestId('dictating').count()).toBe(0);
    await side.getByRole('button', { name: 'Dictate' }).click();
    await side.getByTestId('dictated').getByText('How many').waitFor(long);
    expect(await row.count()).toBe(1);
    await expect.poll(() => box.inputValue(), long).toBe('Main words.');
    await page.keyboard.press('Enter');
    await side.getByTestId('agent-message').filter({ hasText: 'Side answer.' }).waitFor(long);
    expect(await side.getByTestId('user-message').allTextContents()).toEqual(['How many retries?']);
    expect(await asks.inputValue()).toBe('');
    expect(await box.inputValue()).toBe('Main words.');
    expect(model.calls()).toBe(2);
  });

  it('says when the microphone is blocked or there is none, and leaves the box as it was', async () => {
    const { app, page } = await start([], [{ final: '' }, { final: '' }, { partials: [['Heard', '']], final: 'Heard.' }]);
    const { box, microphone, row, words } = parts(page);
    await box.fill('mine');
    await page.evaluate(() => {
      const devices = navigator.mediaDevices as MediaDevices & { real?: MediaDevices['getUserMedia'] };
      devices.real = devices.getUserMedia.bind(devices);
      devices.getUserMedia = () => Promise.reject(new DOMException('', 'NotFoundError'));
    });
    await microphone.click();
    await page.getByText('No microphone found. Connect one, such as a headset, and try again.').waitFor(long);
    expect(await row.count()).toBe(0);
    expect(await box.inputValue()).toBe('mine');
    await page.evaluate(() => {
      const devices = navigator.mediaDevices as MediaDevices & { real?: MediaDevices['getUserMedia'] };
      devices.getUserMedia = devices.real!;
    });

    // Refused where the app asks for it, as the system's own refusal comes back.
    await app.evaluate(({ session, shell }) => {
      session.defaultSession.setPermissionRequestHandler((_contents, _permission, answer) => answer(false));
      const g = globalThis as { opened?: string[] };
      g.opened = [];
      shell.openExternal = async (url: string) => void g.opened!.push(url);
    });
    await microphone.click();
    await page.getByText('Koda can’t use the microphone.').waitFor(long);
    expect(await page.getByText('No microphone found.').count()).toBe(0);
    expect(await row.count()).toBe(0);
    expect(await box.inputValue()).toBe('mine');
    await page.getByRole('button', { name: 'Open System Settings' }).click();
    await expect.poll(() => app.evaluate(() => (globalThis as { opened?: string[] }).opened), long).toEqual([
      'x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone',
    ]);

    // Turned on, it works, and the line goes.
    await app.evaluate(({ session }) => session.defaultSession.setPermissionRequestHandler((_contents, _permission, answer) => answer(true)));
    await microphone.click();
    await words.getByText('Heard').waitFor(long);
    expect(await page.getByText('Koda can’t use the microphone.').count()).toBe(0);
  });

  it('asks before its one download, goes on after one that stopped, and waits for the user to start', async () => {
    const text = 'm'.repeat(4000);
    const asked: string[] = [];
    let rest: (() => void) | undefined;
    let refuse = false;
    download = createServer((request, response) => {
      const from = Number(/bytes=(\d+)-/.exec(request.headers.range ?? '')?.[1] ?? 0);
      asked.push(request.headers.range ?? 'all');
      if (refuse) return void request.socket.destroy();
      response.writeHead(from ? 206 : 200, { 'content-length': text.length - from, ...(from && { 'content-range': `bytes ${from}-${text.length - 1}/${text.length}` }) });
      response.write(text.slice(from, 2000));
      rest = () => void response.end(text.slice(Math.max(from, 2000)));
    });
    await new Promise<void>((resolve) => download!.listen(0, '127.0.0.1', resolve));
    const { port } = download.address() as { port: number };
    const { page } = await start([], [{ partials: [['Open the', 'file']], final: 'Open the file.' }], { url: `http://127.0.0.1:${port}/model`, text });
    const { box, microphone, row, words } = parts(page);
    const card = page.getByTestId('speech-download');
    const pressed = (name: string) => card.getByRole('button', { name }).click();

    await microphone.click();
    await card.getByText('Download speech recognition?').waitFor(long);
    expect(await row.count()).toBe(0);
    await pressed('Not now');
    expect(await card.count()).toBe(0);
    // The keys are the box's again.
    await expect.poll(() => box.evaluate((el) => el === document.activeElement), long).toBe(true);
    expect(asked).toEqual([]);
    await page.keyboard.press('Meta+d');
    await pressed('Download');
    await card.getByText('Downloading speech recognition').waitFor(long);
    await card.getByRole('progressbar').waitFor(long);
    await expect.poll(() => rest !== undefined, long).toBe(true);
    // Typing goes on meanwhile.
    await box.fill('mine');
    refuse = true;
    download.closeAllConnections();
    await card.getByText('Check your internet connection.').waitFor(long);
    refuse = false;
    rest = undefined;
    await pressed('Try again');
    await expect.poll(() => rest !== undefined, long).toBe(true);
    expect(asked.at(-1)).toBe('bytes=2000-');
    rest!();
    await card.getByText('Dictation is ready').waitFor(long);
    expect(await row.count()).toBe(0);
    await microphone.click();
    await words.getByText('file').waitFor(long);
    expect(await card.count()).toBe(0);
  });

  it('listens with the microphone chosen in Settings, and says which it is', async () => {
    const { page } = await start([], [{ final: '' }, { final: '' }, { final: '' }]);
    const { microphone, row } = parts(page);
    const using = page.locator('.microphone-name');
    // Chromium's fake ones: one that stands for the system's, and two with names.
    await microphone.click();
    await expect.poll(() => using.textContent(), long).toMatch(/Fake/);
    await page.keyboard.press('Escape');
    await row.waitFor({ state: 'detached', ...long });

    await page.getByRole('button', { name: 'Settings' }).click();
    await page.getByRole('button', { name: 'Conversation', exact: true }).click();
    const chosen = page.getByRole('button', { name: 'Microphone', exact: true });
    await expect.poll(() => chosen.textContent(), long).toMatch(/^System \(Fake/);
    await chosen.click();
    await page.getByRole('menuitemradio', { name: 'Fake Audio Input 2' }).click();
    expect(await chosen.textContent()).toBe('Fake Audio Input 2');
    await page.keyboard.press('Escape');
    await microphone.click();
    await expect.poll(() => using.textContent(), long).toBe('Fake Audio Input 2');
    await page.keyboard.press('Escape');
    await row.waitFor({ state: 'detached', ...long });

    // Not there any more.
    await page.evaluate(() => {
      const { mediaDevices } = navigator;
      const real = mediaDevices.enumerateDevices.bind(mediaDevices);
      mediaDevices.enumerateDevices = async () => (await real()).filter((device) => device.label !== 'Fake Audio Input 2');
    });
    await microphone.click();
    await expect.poll(() => using.textContent(), long).toMatch(/^Fake Audio Input 2 not found\. Using Fake.+\.$/);
  });

  it('stops listening when the window goes out of sight', async () => {
    const { app, page } = await start([], [{ partials: [['So', 'far']], final: 'So far.' }]);
    const { box, microphone, words, row } = parts(page);
    await microphone.click();
    await words.getByText('far').waitFor(long);
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].emit('minimize'));
    await row.waitFor({ state: 'detached', ...long });
    expect(await box.inputValue()).toBe('So far.');
  });

  it('knows what the project is called on whose page it is', async () => {
    const { app, page, heard } = await start([], [{ partials: [['So', 'far']], final: 'So far.' }]);
    await app.evaluate(() => (globalThis as unknown as { kodaTestConnection: { request(method: string, params: unknown): Promise<unknown> } }).kodaTestConnection.request('project/create', { name: 'Rainy Days', roots: [] }));
    await page.getByTestId('projects').locator('button.project', { hasText: 'Rainy Days' }).click();
    await page.getByTestId('project-page').getByRole('button', { name: 'Dictate' }).click();
    await page.getByTestId('dictated').getByText('far').waitFor(long);
    expect(heard().find((h) => h.type === 'start')?.project).toBe('Rainy Days');
  });
});
