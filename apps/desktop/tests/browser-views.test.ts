// The Browser pane's views in the main process, with Electron stood in for:
// an id open for one thread isn't handed to another (a reloaded page counts
// its ids from 1 again), a pane drawn again gets its thread's page as it
// was left, and closing them all, or a thread's, takes them off the window.
// Its setting's file survives saves that come at once.
import { mkdtempSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';

type Listener = (event: { preventDefault(): void }) => void;
const made: Array<{ focusOnNavigation?: boolean; focus: ReturnType<typeof vi.fn>; on: Map<string, Listener> }> = [];
const showMessageBoxSync = vi.fn(() => 0);
vi.mock('electron', () => {
  class WebContentsView {
    constructor({ webPreferences }: { webPreferences: { focusOnNavigation?: boolean } }) {
      made.push({ focusOnNavigation: webPreferences.focusOnNavigation, focus: this.webContents.focus, on: this.listeners });
    }
    listeners = new Map<string, Listener>();
    webContents = {
      focus: vi.fn(),
      loadURL: async () => {},
      reload: () => {},
      on: (event: string, listener: Listener) => void this.listeners.set(event, listener),
      setWindowOpenHandler: () => {},
      close: vi.fn(),
      getURL: () => 'http://127.0.0.1:5173/',
      getTitle: () => 'App',
      isLoading: () => false,
      navigationHistory: { canGoBack: () => true, canGoForward: () => false, goBack: () => {}, goForward: () => {} },
    };
    setVisible() {}
  }
  const session = { fromPartition: () => ({ setPermissionRequestHandler: () => {}, setPermissionCheckHandler: () => {} }) };
  return { WebContentsView, session, clipboard: {}, dialog: { showMessageBoxSync: () => showMessageBoxSync() }, shell: {}, systemPreferences: {} };
});

// A write as the system may do it: in pieces, the file emptied first.
vi.mock('node:fs/promises', async (importOriginal) => {
  const fs = await importOriginal<typeof import('node:fs/promises')>();
  return {
    ...fs,
    writeFile: async (file: string, data: string) => {
      const handle = await fs.open(file, 'w');
      try {
        const half = Math.floor(data.length / 2);
        await handle.write(data.slice(0, half));
        await new Promise((resolve) => setTimeout(resolve, 5));
        await handle.write(data.slice(half));
      } finally {
        await handle.close();
      }
    },
  };
});

const { BrowserViews } = await import('../src/main/browser-views');

function views(folder = mkdtempSync(path.join(tmpdir(), 'kbv-'))) {
  const children: unknown[] = [];
  const contentView = {
    addChildView: (v: unknown) => children.push(v),
    removeChildView: (v: unknown) => children.splice(children.indexOf(v), 1),
  };
  const stored = path.join(folder, 'browser-storage.json');
  const browsers = new BrowserViews(
    () => ({ contentView }) as never,
    () => {},
    { stored, partitions: path.join(folder, 'Partitions') },
  );
  return { browsers, children, folder, stored };
}

const a = { threadId: 'thread-a', folder: '/work/a' };
const b = { threadId: 'thread-b', folder: '/work/b' };

describe('browser views', () => {
  it('refuses an id open for another thread, and opens it once for its own', async () => {
    const { browsers, children } = views();
    expect(await browsers.open('browser-1', a)).toBeNull();
    // Opened again (its thread shown again): the same page, as it was.
    expect(await browsers.open('browser-1', a)).toEqual({
      id: 'browser-1',
      url: 'http://127.0.0.1:5173/',
      title: 'App',
      canGoBack: true,
      canGoForward: false,
      loading: false,
      viewport: 'responsive',
    });
    expect(children).toHaveLength(1);
    await expect(browsers.open('browser-1', b)).rejects.toThrow(/another thread/);
    await expect(browsers.open('browser-1', { ...a, folder: '/work/elsewhere' })).rejects.toThrow(/another thread/);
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

describe('the keyboard', () => {
  it('goes to a page when it is opened, and not when one arrives', async () => {
    const { browsers } = views();
    await browsers.open('browser-1', a);
    const { focusOnNavigation, focus } = made.at(-1)!;
    expect(focusOnNavigation).toBe(false);
    browsers.act('browser-1', 'reload');
    await expect(browsers.go('browser-1', 'file:///etc/passwd')).rejects.toThrow(/web address/);
    expect(focus).not.toHaveBeenCalled();
    await browsers.go('browser-1', 'localhost:5173');
    browsers.act('browser-1', 'back');
    browsers.act('browser-1', 'forward');
    expect(focus).toHaveBeenCalledTimes(3);
  });
});

describe('a page that asks before it is left', () => {
  it('is left once the user says so, and stays otherwise', async () => {
    const { browsers } = views();
    await browsers.open('browser-1', a);
    const asks = made.at(-1)!.on.get('will-prevent-unload')!;
    for (const [answer, left] of [[0, 1], [1, 0]]) {
      showMessageBoxSync.mockReturnValueOnce(answer);
      const preventDefault = vi.fn();
      asks({ preventDefault });
      expect(preventDefault).toHaveBeenCalledTimes(left);
    }
  });
});

describe('a thread that goes', () => {
  it('takes its pages with it, and leaves other threads’', async () => {
    const { browsers, children } = views();
    await browsers.open('browser-1', a);
    await browsers.open('browser-2', b);
    browsers.closeThread('thread-a');
    expect(children).toHaveLength(1);
    expect(() => browsers.place('browser-1', null)).toThrow(/refused/);
    browsers.place('browser-2', null);
  });
});

describe("the Browser's setting", () => {
  it('survives saves at once: the file is whole and has both, so the next start keeps the saved sign-ins', async () => {
    const { browsers, folder, stored } = views();
    await browsers.setKeepCookies('thread');
    // Two threads open their Browser together, each saving the list of threads with one.
    await Promise.all([
      browsers.open('browser-1', { threadId: 'a', folder: '/work/a' }),
      browsers.open('browser-2', { threadId: 'thread-with-a-much-longer-id', folder: '/work/b' }),
    ]);
    expect(JSON.parse(readFileSync(stored, 'utf8'))).toMatchObject({
      keepCookies: 'session',
      sessions: ['a', 'thread-with-a-much-longer-id'],
    });
    // Read whole at the next start: Per thread still, so nothing saved is swept.
    expect(await views(folder).browsers.keepCookies()).toBe('thread');
  });
});
