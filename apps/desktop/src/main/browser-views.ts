// The Browser pane's pages: Electron views over the window, one per pane
// that opened one (`browser.ts` has the rules they follow).
import { type BrowserWindow, clipboard, dialog, type Session, session, shell, WebContentsView } from 'electron';
import { readdir, readFile, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { type BrowserState, mayVisit, placed, type Rect, urlFor, type Viewport } from './browser';
import {
  type KeepCookies,
  keepCookies,
  type Owner,
  owner,
  parseStored,
  partitionFor,
  savedFolder,
  type Stored,
  unused,
  used,
} from './browser-storage';

interface Page {
  view: WebContentsView;
  owner: Owner;
  partition: string;
  /** A file the person opened, the one file: URL it may show. */
  file: string | null;
  rect: Rect | null;
  viewport: Viewport;
}

/** Where the main process keeps the Browser's setting, and where Electron keeps saved partitions. */
export interface BrowserPaths {
  /** `browser-storage.json`. */
  stored: string;
  /** Electron's `Partitions` folder. */
  partitions: string;
}

export class BrowserViews {
  private readonly pages = new Map<string, Page>();
  private readonly configured = new WeakSet<Session>();
  private stored: Promise<Stored>;

  constructor(
    private readonly window: () => BrowserWindow | null,
    private readonly tell: (state: BrowserState) => void,
    private readonly paths: BrowserPaths,
    private readonly changed: (keep: KeepCookies) => void = () => {},
  ) {
    this.stored = readFile(paths.stored, 'utf8').then(parseStored, () => parseStored(null));
    // What an earlier setting saved and a quit cut short goes now.
    void this.stored.then((s) => this.sweep(s.keepCookies)).catch(() => {});
  }

  private session(partition: string) {
    const s = session.fromPartition(partition);
    if (!this.configured.has(s)) {
      this.configured.add(s);
      s.setPermissionRequestHandler((_c, _p, callback) => callback(false));
      s.setPermissionCheckHandler(() => false);
    }
    return s;
  }

  private async save(next: Stored) {
    this.stored = Promise.resolve(next);
    await writeFile(this.paths.stored, JSON.stringify(next, null, 2));
  }

  /** Delete a saved partition: its data, then its folder. */
  private async delete(partition: string) {
    const folder = savedFolder(partition);
    if (!folder || [...this.pages.values()].some((p) => p.partition === partition)) return;
    const s = session.fromPartition(partition);
    await s.clearData().catch(() => {});
    await s.clearAuthCache().catch(() => {});
    await rm(path.join(this.paths.partitions, folder), { recursive: true, force: true }).catch(() => {});
  }

  /** Delete the saved partitions `keep` doesn't use. */
  private async sweep(keep: KeepCookies) {
    const names = await readdir(this.paths.partitions).catch(() => [] as string[]);
    for (const name of names) if (unused(name, keep)) await this.delete(`persist:${name}`);
  }

  /** Where cookies are kept: Until quit, Shared or Per session. */
  async keepCookies(): Promise<KeepCookies> {
    return (await this.stored).keepCookies;
  }

  /**
   * Keep cookies another way: the open pages move to the new place, at the
   * same address, and what the earlier setting saved is deleted.
   */
  async setKeepCookies(sent: unknown): Promise<void> {
    const keep = keepCookies(sent);
    const now = await this.stored;
    if (now.keepCookies === keep) return;
    await this.save({ keepCookies: keep, sessions: keep === 'session' ? now.sessions : [] });
    for (const [id, page] of this.pages) await this.move(id, page, partitionFor(keep, page.owner));
    await this.sweep(keep);
    this.changed(keep);
  }

  /** The page's view, made again in `partition`, at the address it had. */
  private async move(id: string, page: Page, partition: string) {
    if (page.partition === partition) return;
    const win = this.window();
    const url = page.view.webContents.getURL();
    win?.contentView.removeChildView(page.view);
    page.view.webContents.close();
    page.partition = partition;
    page.view = this.view(id, page);
    if (page.rect) this.place(id, page.rect);
    if (url && mayVisit(url, page.file)) await page.view.webContents.loadURL(url).catch(() => {});
  }

  /** A view for `page` in its partition, over the window, hidden until placed. */
  private view(id: string, page: Page): WebContentsView {
    const view = new WebContentsView({
      webPreferences: { session: this.session(page.partition), sandbox: true, contextIsolation: true, nodeIntegration: false },
    });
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
    this.window()?.contentView.addChildView(view);
    return view;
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

  /** A page for pane `id` of a session, empty until something is opened. */
  async open(id: unknown, sent: unknown): Promise<void> {
    if (typeof id !== 'string' || !/^[\w-]{1,64}$/.test(id)) throw new Error('refused: a browser id');
    const who = owner(sent);
    if (this.pages.has(id)) return;
    if (!this.window()) throw new Error('refused: no window');
    const stored = await this.stored;
    if (this.pages.has(id)) return;
    const page = { owner: who, partition: partitionFor(stored.keepCookies, who), file: null, rect: null, viewport: 'responsive' } as Page;
    page.view = this.view(id, page);
    this.pages.set(id, page);
    if (stored.keepCookies === 'session') {
      // Claude keeps 32 sessions' browsers; the least recently used go.
      const next = used(stored.sessions, who.sessionId);
      await this.save({ ...stored, sessions: next.sessions });
      for (const gone of next.dropped) await this.delete(partitionFor('session', { sessionId: gone, folder: null }));
    }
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
        const keep = await this.keepCookies();
        // Claude's words, for what this page's browser keeps.
        const answer = await dialog.showMessageBox(win, {
          type: 'warning',
          message: 'Clear browsing data?',
          detail:
            keep === 'shared' && savedFolder(page.partition)
              ? 'This deletes the cookies, sign-ins, and site data the browser saves for every session in this project. You’ll need to sign in to sites again.'
              : keep === 'session'
                ? 'This deletes the cookies, sign-ins, and site data saved for this session’s browser. You’ll need to sign in to sites again.'
                : 'This deletes the cookies, sign-ins, and site data the browser keeps until the app quits, for every session. You’ll need to sign in to sites again.',
          buttons: ['Clear data', 'Cancel'],
          defaultId: 1,
          cancelId: 1,
        });
        if (answer.response === 0) {
          const s = this.session(page.partition);
          await s.clearData();
          await s.clearAuthCache();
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
