// The Browser pane's pages: Electron views over the window, one per pane
// that opened one (`browser.ts` has the rules they follow).
import { BrowserWindow, clipboard, dialog, session, shell, WebContentsView } from 'electron';
import { writeFile } from 'node:fs/promises';
import { pathToFileURL } from 'node:url';
import { type BrowserState, mayVisit, placed, type Rect, urlFor, type Viewport } from './browser';

/** The pages' session: in memory, so cookies last until the app quits. */
const PARTITION = 'koda-browser';

interface Page {
  view: WebContentsView;
  /** A file the person opened, the one file: URL it may show. */
  file: string | null;
  rect: Rect | null;
  viewport: Viewport;
}

export class BrowserViews {
  private readonly pages = new Map<string, Page>();
  private configured = false;

  constructor(
    private readonly window: () => BrowserWindow | null,
    private readonly tell: (state: BrowserState) => void,
  ) {}

  private session() {
    const s = session.fromPartition(PARTITION);
    if (!this.configured) {
      this.configured = true;
      s.setPermissionRequestHandler((_c, _p, callback) => callback(false));
      s.setPermissionCheckHandler(() => false);
    }
    return s;
  }

  private page(id: unknown): Page {
    if (typeof id !== 'string') throw new Error('refused: a browser is named by its id');
    const page = this.pages.get(id);
    if (!page) throw new Error('refused: not a browser this window opened');
    return page;
  }

  private state(id: string, page: Page) {
    const c = page.view.webContents;
    this.tell({
      id,
      url: c.getURL(),
      title: c.getTitle(),
      canGoBack: c.navigationHistory.canGoBack(),
      canGoForward: c.navigationHistory.canGoForward(),
      loading: c.isLoading(),
    });
  }

  /** A page for pane `id`, empty until something is opened. */
  open(id: unknown): void {
    if (typeof id !== 'string' || !/^[\w-]{1,64}$/.test(id)) throw new Error('refused: a browser id');
    if (this.pages.has(id)) return;
    const win = this.window();
    if (!win) throw new Error('refused: no window');
    const view = new WebContentsView({
      webPreferences: { session: this.session(), sandbox: true, contextIsolation: true, nodeIntegration: false },
    });
    const page: Page = { view, file: null, rect: null, viewport: 'responsive' };
    this.pages.set(id, page);
    const c = view.webContents;
    // Only the web, or the file opened: anything else stays where it is.
    c.on('will-navigate', (event, url) => {
      if (!mayVisit(url, page.file)) event.preventDefault();
    });
    c.on('will-redirect', (event, url) => {
      if (!mayVisit(url, page.file)) event.preventDefault();
    });
    // A new window opens in this page, as a pane has one page.
    c.setWindowOpenHandler(({ url }) => {
      if (mayVisit(url, page.file)) void c.loadURL(url);
      return { action: 'deny' };
    });
    for (const event of ['did-navigate', 'did-navigate-in-page', 'page-title-updated', 'did-start-loading', 'did-stop-loading'] as const) {
      c.on(event as 'did-navigate', () => this.state(id, page));
    }
    view.setVisible(false);
    win.contentView.addChildView(view);
  }

  /** Where the pane is in the window, or null while it isn't shown. */
  place(id: unknown, rect: unknown): void {
    const page = this.page(id);
    const r = rect as Rect | null;
    const ok = (n: unknown) => typeof n === 'number' && Number.isFinite(n) && n >= 0 && n < 20_000;
    if (r && ok(r.x) && ok(r.y) && ok(r.width) && ok(r.height) && r.width > 0 && r.height > 0) {
      page.rect = { x: Math.round(r.x), y: Math.round(r.y), width: Math.round(r.width), height: Math.round(r.height) };
      page.view.setBounds(placed(page.rect, page.viewport));
      page.view.setVisible(true);
    } else {
      page.rect = null;
      page.view.setVisible(false);
    }
  }

  /** Open what the address bar says. */
  async go(id: unknown, typed: unknown): Promise<void> {
    const page = this.page(id);
    const url = typeof typed === 'string' ? urlFor(typed) : null;
    if (!url) throw new Error('refused: type a web address (http or https)');
    page.file = null;
    await page.view.webContents.loadURL(url).catch(() => {});
  }

  act(id: unknown, action: unknown): void {
    const c = this.page(id).view.webContents;
    if (action === 'back') c.navigationHistory.goBack();
    else if (action === 'forward') c.navigationHistory.goForward();
    else if (action === 'reload') c.reload();
    else if (action === 'stop') c.stop();
    else throw new Error('refused: back, forward, reload or stop');
  }

  /** The "⋯" menu's actions. */
  async menu(id: unknown, action: unknown, value?: unknown): Promise<void> {
    const page = this.page(id);
    const c = page.view.webContents;
    const url = c.getURL();
    const web = url.startsWith('http://') || url.startsWith('https://');
    switch (action) {
      case 'openExternal':
        if (web) await shell.openExternal(url);
        return;
      case 'copyLink':
        if (url) clipboard.writeText(url);
        return;
      case 'screenshot': {
        const win = this.window();
        if (!win || !url) return;
        const picked = await dialog.showSaveDialog(win, { title: 'Save screenshot', defaultPath: 'screenshot.png' });
        if (picked.canceled || !picked.filePath) return;
        const image = await c.capturePage();
        await writeFile(picked.filePath, image.toPNG());
        return;
      }
      case 'openFile': {
        const win = this.window();
        if (!win) return;
        const picked = await dialog.showOpenDialog(win, {
          title: 'Open HTML file',
          properties: ['openFile'],
          filters: [{ name: 'HTML', extensions: ['html', 'htm'] }],
        });
        if (picked.canceled || !picked.filePaths[0]) return;
        page.file = picked.filePaths[0];
        await c.loadURL(pathToFileURL(page.file).toString()).catch(() => {});
        return;
      }
      case 'viewport':
        if (value !== 'responsive' && value !== 'mobile' && value !== 'tablet') throw new Error('refused: a viewport');
        page.viewport = value;
        if (page.rect) page.view.setBounds(placed(page.rect, page.viewport));
        return;
      case 'clear': {
        const win = this.window();
        if (!win) return;
        const answer = await dialog.showMessageBox(win, {
          type: 'warning',
          message: 'Clear browsing data?',
          detail: 'Cookies, storage and the cache of the Browser pane go, for every pane.',
          buttons: ['Clear', 'Cancel'],
          defaultId: 1,
          cancelId: 1,
        });
        if (answer.response === 0) {
          await this.session().clearStorageData();
          await this.session().clearCache();
        }
        return;
      }
      default:
        throw new Error('refused: not a browser action');
    }
  }

  /** Local dev servers that answer, as Claude's "Detect dev server" finds one. */
  static async detect(): Promise<string[]> {
    const ports = [3000, 3001, 4173, 4200, 5000, 5173, 5174, 8000, 8080, 8787];
    const found = await Promise.all(
      ports.map(async (port) => {
        const url = `http://localhost:${port}/`;
        try {
          await fetch(url, { method: 'HEAD', signal: AbortSignal.timeout(400) });
          return url;
        } catch {
          return null;
        }
      }),
    );
    return found.filter((u): u is string => u !== null);
  }

  close(id: unknown): void {
    const page = this.page(id);
    this.pages.delete(id as string);
    this.window()?.contentView.removeChildView(page.view);
    page.view.webContents.close();
  }
}
