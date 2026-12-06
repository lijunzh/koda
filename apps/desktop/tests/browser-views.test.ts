// The Browser pane's views in the main process, with Electron stood in for:
// an id open for one session isn't handed to another (a reloaded page counts
// its ids from 1 again), and closing them all takes every view off the window.
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';

vi.mock('electron', () => {
  class WebContentsView {
    webContents = { on: () => {}, setWindowOpenHandler: () => {}, close: vi.fn() };
    setVisible() {}
  }
  const session = { fromPartition: () => ({ setPermissionRequestHandler: () => {}, setPermissionCheckHandler: () => {} }) };
  return { WebContentsView, session, clipboard: {}, dialog: {}, shell: {}, systemPreferences: {} };
});

const { BrowserViews } = await import('../src/main/browser-views');

function views() {
  const children: unknown[] = [];
  const contentView = {
    addChildView: (v: unknown) => children.push(v),
    removeChildView: (v: unknown) => children.splice(children.indexOf(v), 1),
  };
  const folder = mkdtempSync(path.join(tmpdir(), 'kbv-'));
  const browsers = new BrowserViews(
    () => ({ contentView }) as never,
    () => {},
    { stored: path.join(folder, 'browser-storage.json'), partitions: path.join(folder, 'Partitions') },
  );
  return { browsers, children };
}

const a = { sessionId: 'session-a', folder: '/work/a' };
const b = { sessionId: 'session-b', folder: '/work/b' };

describe('browser views', () => {
  it('refuses an id open for another session, and opens it once for its own', async () => {
    const { browsers, children } = views();
    await browsers.open('browser-1', a);
    await browsers.open('browser-1', a);
    expect(children).toHaveLength(1);
    await expect(browsers.open('browser-1', b)).rejects.toThrow(/another session/);
    await expect(browsers.open('browser-1', { ...a, folder: '/work/elsewhere' })).rejects.toThrow(/another session/);
    expect(children).toHaveLength(1);
    await browsers.open('browser-2', b);
    expect(children).toHaveLength(2);
  });

  it('closes every view when the page that opened them is gone', async () => {
    const { browsers, children } = views();
    await browsers.open('browser-1', a);
    await browsers.open('browser-2', b);
    browsers.closeAll();
    expect(children).toEqual([]);
    expect(() => browsers.place('browser-1', null)).toThrow(/refused/);
    // The new page's browser-1 is a new view, whoever's it is.
    await browsers.open('browser-1', b);
    expect(children).toHaveLength(1);
  });
});
