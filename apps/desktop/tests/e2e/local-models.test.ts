// Local models under the model menu's "More models": one at the address
// config.toml gives, though another provider is the default, and how to
// start a server when none answers. A real `koda serve` lists them.
import { mkdirSync, writeFileSync } from 'node:fs';
import http from 'node:http';
import type { AddressInfo } from 'node:net';
import path from 'node:path';
import { afterEach, describe, expect, it } from 'vitest';
import { scratch } from '../helpers';
import { holdRequests, koda, type OpenApp, openApp, shutDown } from './app';

let open: OpenApp | undefined;
let server: http.Server | undefined;
let kept: string | undefined;
const homes: string[] = [];

afterEach(async () => {
  if (open && kept !== undefined) await open.app.evaluate(({ clipboard }, text) => clipboard.writeText(text), kept);
  kept = undefined;
  server?.close();
  server?.closeAllConnections();
  server = undefined;
  await shutDown(open, homes.splice(0));
  open = undefined;
});

/** The app on Anthropic, with every local provider at `address`, whatever runs on this machine. */
async function openWith(address: string) {
  const home = scratch();
  homes.push(home);
  mkdirSync(path.join(home, 'koda'));
  writeFileSync(
    path.join(home, 'koda', 'config.toml'),
    [
      'model_provider = "anthropic"',
      'model = "claude-haiku"',
      ...['lm-studio', 'ollama', 'llama-cpp', 'vllm'].map(
        (id) => `[model_providers.${id}]\nbase_url = "${id === 'llama-cpp' ? address : 'http://127.0.0.1:9/v1'}"`,
      ),
      '',
    ].join('\n'),
  );
  // No provider with a key is asked, whatever this shell exports.
  const keys = ['ANTHROPIC_API_KEY', ...Object.keys(process.env).filter((name) => name.endsWith('_API_KEY'))];
  open = await openApp(home, Object.fromEntries(keys.map((name) => [name, ''])));
  const { page } = open;
  await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
  const button = page.getByRole('button', { name: 'Model', exact: true });
  await button.waitFor({ timeout: 30_000 });
  await button.click();
  await page.getByRole('menuitem', { name: 'More models' }).click();
  return { page, button, menu: page.getByRole('menu', { name: 'More models' }) };
}

const shot = async (name: string) => {
  if (process.env.KODA_SHOTS) await open!.page.screenshot({ path: path.join(process.env.KODA_SHOTS, `${name}.png`) });
};

describe.skipIf(!koda)('local models', () => {
  it('lists those of the address in config.toml, but none that can only embed', async () => {
    server = http.createServer((req, res) => {
      if (req.url !== '/v1/models') return void res.writeHead(404).end();
      res.end(JSON.stringify({ data: [{ id: 'my-local-model' }, { id: 'nomic-embed-text:latest' }] }));
    });
    await new Promise<void>((resolve) => server!.listen(0, '127.0.0.1', resolve));
    const { page, button, menu } = await openWith(`http://127.0.0.1:${(server.address() as AddressInfo).port}/v1`);
    const model = menu.getByRole('menuitem', { name: 'my-local-model' });
    await model.waitFor({ timeout: 15_000 });
    await shot('local-running');
    expect(await menu.getByText('llama.cpp', { exact: true }).count()).toBe(1);
    expect(await menu.getByText('nomic-embed-text').count()).toBe(0);
    expect(await menu.getByText('Local models', { exact: true }).count()).toBe(0);
    await model.click();
    await expect.poll(() => button.textContent()).toBe('my-local-model');

    // While it runs, nothing about starting one; once it has stopped, how to.
    await button.click();
    await page.getByRole('menuitem', { name: 'More models' }).click();
    await menu.getByText('Nothing here').or(page.getByText('Nothing here')).waitFor({ timeout: 15_000 });
    await page.keyboard.press('Escape');
    server.close();
    server.closeAllConnections();
    await button.click();
    await page.getByRole('menuitem', { name: 'More models' }).click();
    await menu.getByText('Local models', { exact: true }).waitFor({ timeout: 15_000 });
  });

  it('says how to start a server when none answers, without waiting for it, and copies the command', async () => {
    const { page, button, menu } = await openWith('http://127.0.0.1:9/v1');
    await menu.getByText('Local models', { exact: true }).waitFor({ timeout: 30_000 });
    await page.keyboard.press('Escape');
    // No list is ever answered now, as with a machine that is asleep: the menu goes on without them.
    await holdRequests(open!.app, 'model/list');
    await button.click();
    await page.getByRole('menuitem', { name: 'More models' }).click();
    await menu.getByText('Local models', { exact: true }).waitFor({ timeout: 30_000 });
    await shot('local-none');
    kept = await open!.app.evaluate(({ clipboard }) => clipboard.readText());
    await menu.getByRole('menuitem', { name: /^llama\.cpp/ }).click();
    await expect.poll(() => open!.app.evaluate(({ clipboard }) => clipboard.readText())).toBe('llama serve');
  });
});
