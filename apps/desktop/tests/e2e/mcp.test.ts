// The `/mcp` dialog, as Claude Code's MCP servers dialog, against a real
// `koda serve`: a server whose command doesn't exist fails, says why, and
// offers Reconnect.
import { appendFileSync, mkdirSync, realpathSync } from 'node:fs';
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

describe.skipIf(!koda)('/mcp', () => {
  it("lists the session's servers, says why one failed, and reconnects", async () => {
    const home = scratch();
    homes.push(home);
    model = await scriptedModel([{ text: 'Hi.' }]);
    useModel(home, model);
    appendFileSync(path.join(home, 'koda', 'config.toml'), '\n[mcp_servers.broken]\ncommand = "/no/such/mcp-server"\n');
    const project = path.join(home, 'project');
    mkdirSync(project);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, realpathSync(project));
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt' });
    await box.waitFor({ timeout: 30_000 });
    await box.fill('Hello');
    await box.press('Enter');
    // The reply, then Send again: the first prompt has gone and the turn ended.
    await page.getByTestId('agent-message').filter({ hasText: 'Hi.' }).waitFor({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Send', exact: true }).waitFor({ timeout: 30_000 });

    // `/mcp` with Esc to close the `/` menu, then Enter runs it.
    await box.fill('/mcp');
    await box.press('Escape');
    await box.press('Enter');
    await page.getByTestId('mcp-dialog').waitFor({ timeout: 30_000 });
    await expect.poll(() => page.getByTestId('mcp-dialog').textContent(), { timeout: 30_000 }).toContain('Failed to connect');
    const row = page.getByTestId('mcp-dialog').getByTestId('mcp-server').filter({ hasText: 'broken' });
    await row.getByRole('button', { name: 'Reconnect' }).click();
    await expect.poll(() => page.getByTestId('mcp-dialog').textContent(), { timeout: 30_000 }).toContain('Reloaded');
    await row.getByRole('button', { name: 'View details' }).click();
    expect(await row.textContent()).toContain('No tools.');
  });
});
