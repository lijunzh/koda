// Attaching to a prompt, driven as a user would against a real `koda serve`
// and a scripted model: the "+" button's "Add files or photos", `@` with a
// file of the session's folder, and a pasted image. The model must get what
// was attached, and the page must not attach a file the user didn't give it;
// a file or link dragged anywhere but the prompt box is refused.
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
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

/** A 1×1 PNG. */
const PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
  'base64',
);

/** The app on the new-session screen, in `project`; the system's file dialog picks `files`. */
async function newSession(replies: Reply[], files: (project: string) => string[]) {
  const home = scratch();
  homes.push(home);
  model = await scriptedModel(replies);
  useModel(home, model);
  // The scripted model takes images, so a pasted one goes to it as one.
  const config = path.join(home, 'koda', 'config.toml');
  writeFileSync(config, `model_input_modalities = ["text", "image"]\n${readFileSync(config, 'utf8')}`);
  const project = path.join(home, 'project');
  mkdirSync(path.join(project, 'src'), { recursive: true });
  writeFileSync(path.join(project, 'notes.md'), 'The launch code is PAPAYA-42.\n');
  writeFileSync(path.join(project, 'src', 'main.rs'), 'fn main() { println!("MANGO-7"); }\n');
  open = await openApp(home);
  const { app, page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  const real = realpathSync(project);
  await app.evaluate(
    ({ dialog }, { folder, picked }) => {
      // A folder for the session, the files for "+".
      dialog.showOpenDialog = (async (_win: unknown, options: { properties?: string[] }) =>
        options.properties?.includes('openFile')
          ? { canceled: false, filePaths: picked }
          : { canceled: false, filePaths: [folder] }) as unknown as typeof dialog.showOpenDialog;
    },
    { folder: real, picked: files(real) },
  );
  await page.getByRole('button', { name: 'New session' }).click();
  await page.getByRole('textbox', { name: 'Prompt' }).waitFor({ timeout: 30_000 });
  return { page, project: real };
}

describe.skipIf(!koda)('attaching to a prompt', () => {
  it('queues a file sent with Enter until the running turn finishes', async () => {
    const held = gate();
    const { page } = await newSession([{ text: 'Ready.', after: held }, { text: 'File read.' }], (project) => [
      path.join(project, 'notes.md'),
    ]);
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.fill('First question');
    await box.press('Enter');
    await page.getByTestId('working').waitFor({ timeout: 30_000 });

    await page.getByRole('button', { name: 'Add to the prompt' }).click();
    await page.getByRole('menuitem', { name: 'Add files or photos' }).click();
    await page.getByTestId('attachments').getByText('notes.md').waitFor();
    await box.fill('Read this file');
    await box.press('Enter');
    await page.getByTestId('queued').getByText('Read this file').waitFor();
    expect(await box.inputValue()).toBe('');

    held.open();
    await page.getByText('File read.').waitFor({ timeout: 30_000 });
    expect(model!.bodies()[1]).toContain('PAPAYA-42');
    expect(await page.getByTestId('queued').count()).toBe(0);
  });

  it('sends a file added with +, then one @ found, and shows each with its message', async () => {
    const { page } = await newSession([{ text: 'It says PAPAYA-42.' }, { text: 'It prints MANGO-7.' }], (project) => [
      path.join(project, 'notes.md'),
    ]);
    const box = page.getByRole('textbox', { name: 'Prompt' });

    // "+" → Add files or photos: a chip, which goes with the first prompt.
    await page.getByRole('button', { name: 'Add to the prompt' }).click();
    await page.getByRole('menuitem', { name: 'Add files or photos' }).click();
    const chips = page.getByTestId('attachments');
    await chips.getByText('notes.md').waitFor({ timeout: 10_000 });
    await box.fill('What does the code say?');
    await box.press('Enter');
    await page.getByText('It says PAPAYA-42.').waitFor({ timeout: 30_000 });
    expect(model!.bodies()[0]).toContain('PAPAYA-42');
    const first = page.getByTestId('user-message').first();
    expect(await first.getByLabel('Attached').textContent()).toContain('notes.md');
    expect(await page.getByTestId('attachments').count()).toBe(0);

    // `@` lists the session's files; Enter puts the path in the text.
    await box.click();
    await box.pressSequentially('explain @mai');
    const list = page.getByTestId('mention-list');
    await list.getByText('src/main.rs').waitFor({ timeout: 10_000 });
    await box.press('Enter');
    await expect.poll(() => box.inputValue()).toBe('explain @src/main.rs ');
    await box.press('Enter');
    await page.getByText('It prints MANGO-7.').waitFor({ timeout: 30_000 });
    expect(model!.bodies()[1]).toContain('MANGO-7');
    // In the text already: no chip for it.
    const second = page.getByTestId('user-message').nth(1);
    expect(await second.textContent()).toContain('explain @src/main.rs');
    expect(await second.getByLabel('Attached').count()).toBe(0);
  });

  it('attaches a pasted image, and nothing the page made up', async () => {
    const { page } = await newSession([{ text: 'A dot.' }], () => []);
    const box = page.getByRole('textbox', { name: 'Prompt' });

    // A paste with an image's bytes: the main process saves it to attach.
    await box.evaluate((el, bytes) => {
      const data = new DataTransfer();
      data.items.add(new File([new Uint8Array(bytes)], 'image.png', { type: 'image/png' }));
      el.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }));
    }, Array.from(PNG));
    await page.getByTestId('attachments').getByText('Pasted image').waitFor({ timeout: 10_000 });
    // Its chip shows a thumbnail of it, made by the main process.
    const thumb = page.getByTestId('attachments').getByTestId('thumbnail');
    await thumb.waitFor({ timeout: 10_000 });
    expect(await thumb.getAttribute('src')).toMatch(/^data:image\/png;base64,/);
    // The main process makes none of an image the page names on its own.
    expect(await page.evaluate(() => window.koda.thumbnail('/etc/hosts').then(() => 'made', (e: Error) => e.message))).toContain('refused');

    // A drop of a File the page built has no path: nothing more is attached.
    await box.evaluate((el) => {
      const data = new DataTransfer();
      data.items.add(new File(['secret'], 'id_ed25519'));
      el.dispatchEvent(new DragEvent('drop', { dataTransfer: data, bubbles: true, cancelable: true }));
    });
    await page.waitForTimeout(500);
    expect(await page.getByTestId('attachments').locator('li').count()).toBe(1);

    await box.fill('What is this?');
    await box.press('Enter');
    await page.getByText('A dot.').waitFor({ timeout: 30_000 });

    // A file or link dragged over the conversation is refused there (its
    // drag cancelled), so dropping it loads nothing; over the prompt box a
    // file is the box's to attach, and text is the text field's. (A drag
    // the page makes has no drop effect to read.)
    const over = (selector: string, type: string) =>
      page.evaluate(
        ([selector, type]) => {
          const data = new DataTransfer();
          if (type === 'Files') data.items.add(new File(['x'], 'notes.txt'));
          else data.setData(type, 'https://example.com/');
          const event = new DragEvent('dragover', { dataTransfer: data, bubbles: true, cancelable: true });
          document.querySelector(selector)!.dispatchEvent(event);
          return event.defaultPrevented;
        },
        [selector, type] as const,
      );
    const attaching = page.locator('.composer.dropping');
    expect(await over('.transcript-area', 'Files')).toBe(true);
    expect(await over('.transcript-area', 'text/uri-list')).toBe(true);
    expect(await over('textarea[aria-label="Prompt"]', 'text/plain')).toBe(false);
    expect(await attaching.count()).toBe(0);
    expect(await over('textarea[aria-label="Prompt"]', 'Files')).toBe(true);
    await attaching.waitFor();
    await box.evaluate((el) => el.dispatchEvent(new DragEvent('dragleave', { bubbles: true, relatedTarget: null })));
    await attaching.waitFor({ state: 'detached' });
    const sent = page.getByTestId('user-message').first();
    expect(await sent.getByLabel('Attached').textContent()).toContain('Pasted image');
    await sent.getByTestId('thumbnail').waitFor({ timeout: 10_000 });
    // The image itself went to the model, read from where it was saved.
    expect(model!.bodies()[0]).toContain('data:image/png;base64,');

    // The page can't send a path of its own past the main process either.
    const refused = await page.evaluate(async () => {
      try {
        // Refused before the session is looked at: the path is the page's own.
        await window.koda.request('turn/start', {
          sessionId: 'any',
          input: [{ type: 'mention', name: 'hosts', path: '/etc/hosts' }],
        });
        return 'sent';
      } catch (e) {
        return (e as Error).message;
      }
    });
    expect(refused).toMatch(/attaches only files the app picked/);
  });
});
