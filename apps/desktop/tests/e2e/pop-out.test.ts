// Popping a pane out into its own window, as Claude Code's app does "to
// work across screens", and docking it back: the Terminal keeps its shell
// (a variable set before is still set after), and closing the window puts
// the pane back in the side panel.
import { mkdirSync, realpathSync } from 'node:fs';
import path from 'node:path';
import type { Page } from 'playwright-core';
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

/** What a terminal shows, from its accessibility tree (WebGL draws on a canvas). */
const screenOf = (page: Page) => page.locator('.xterm-accessibility-tree').first();

describe.skipIf(!koda)('popping panes out', () => {
  it('pops the Terminal and Changes out, keeps the shell, and docks them back', async () => {
    const home = scratch();
    homes.push(home);
    mkdirSync(path.join(home, 'project'));
    const project = realpathSync(path.join(home, 'project'));
    model = await scriptedModel([{ text: 'Hello.' }]);
    useModel(home, model);
    open = await openApp(home);
    const { app, page } = open;
    await page.getByRole('button', { name: 'New session' }).waitFor({ timeout: 30_000 });
    await app.evaluate(({ dialog }, picked) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [picked] })) as typeof dialog.showOpenDialog;
    }, project);
    await page.getByRole('button', { name: 'New session' }).click();
    const box = page.getByRole('textbox', { name: 'Prompt', exact: true });
    await box.fill('Hi');
    await box.press('Enter');
    await page.getByTestId('agent-message').filter({ hasText: 'Hello.' }).waitFor({ timeout: 30_000 });

    // A shell, with a variable set in it.
    await page.keyboard.press('Meta+j');
    const pane = page.getByTestId('terminal-pane');
    await expect.poll(() => screenOf(page).innerText(), { timeout: 15_000 }).toContain("In Koda's sandbox");
    await pane.locator('.xterm').click();
    await page.keyboard.type('export KODA_MARK=popped-$((40+2))\n');
    const side = page.getByTestId('side-panel');

    // Pop out: a window of its own, titled by the pane and the session.
    const opened = app.waitForEvent('window');
    await side.getByRole('button', { name: 'Pop out Terminal' }).click();
    const child = await opened;
    await child.getByTestId('popped-out-pane').waitFor({ timeout: 10_000 });
    expect(await child.title()).toMatch(/^Terminal — /);
    expect(await side.getByRole('tab', { name: 'Terminal' }).count()).toBe(0);
    expect(await page.getByTestId('terminal-pane').count()).toBe(0);
    // The same shell: what it printed came along, and the variable is set.
    await expect.poll(() => screenOf(child).innerText(), { timeout: 10_000 }).toContain("In Koda's sandbox");
    await child.locator('.xterm').click();
    await child.keyboard.type('echo mark=$KODA_MARK\n');
    await expect.poll(() => screenOf(child).innerText(), { timeout: 15_000 }).toContain('mark=popped-42');
    // Its "⋯" comes along, and its menu opens in the window.
    await child.getByRole('button', { name: 'Terminal settings' }).click();
    await child.getByRole('menuitem', { name: /Find in terminal/ }).waitFor();
    await child.keyboard.press('Escape');

    // Dock: back in the panel, in front, the same shell still.
    await child.getByRole('button', { name: 'Dock Terminal' }).click();
    await expect.poll(() => child.isClosed()).toBe(true);
    await side.getByRole('tab', { name: 'Terminal', selected: true }).waitFor();
    await expect.poll(() => screenOf(page).innerText(), { timeout: 10_000 }).toContain('mark=popped-42');
    await page.getByTestId('terminal-pane').locator('.xterm').click();
    await page.keyboard.type('echo again=$KODA_MARK\n');
    await expect.poll(() => screenOf(page).innerText(), { timeout: 15_000 }).toContain('again=popped-42');

    // Changes popped out, its window closed by the user: the pane comes back.
    await page.keyboard.press('Meta+Shift+d');
    await side.getByRole('tab', { name: 'Changes', selected: true }).waitFor();
    const second = app.waitForEvent('window');
    await side.getByRole('button', { name: 'Pop out Changes' }).click();
    const changes = await second;
    await changes.getByTestId('popped-out-pane').waitFor({ timeout: 10_000 });
    expect(await changes.locator('[data-testid="popped-out-pane"]').getAttribute('data-pane')).toBe('changes');
    await changes.close();
    await side.getByRole('tab', { name: 'Changes', selected: true }).waitFor({ timeout: 10_000 });
  });
});
