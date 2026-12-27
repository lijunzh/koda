// The Browser pane's pages: Electron views over the window, one per pane
// that opened one (`browser.ts` has the rules they follow). A page is its
// thread's: it stays, hidden, while its pane isn't drawn (another thread
// on screen), and closes when its tab does, when its thread is archived or
// deleted, or with the window's page.
import { type BrowserWindow, clipboard, dialog, type Session, session, shell, systemPreferences, WebContentsView } from 'electron';
import { randomUUID } from 'node:crypto';
import { readdir, readFile, rename, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { type BrowserState, mayVisit, placed, type Rect, urlFor, type Viewport } from './browser';
import {
  BROWSERS,
  type BrowserId,
  Blocked,
  cookieRows,
  chromiumVersion,
  decrypt,
  hostRows,
  importMessages,
  KeychainError,
  keychainKey,
  listProfiles,
  type Profile,
  profileStorage,
  type Sensitive,
  sitesOf,
  toCookie,
  under,
  withCopy,
} from './browser-import';
import {
  expired,
  type Imported,
  type KeepCookies,
  keepCookies,
  MEMORY_PARTITION,
  type Owner,
  owner,
  parseStored,
  storedText,
  partitionFor,
  savedFolder,
  recorded,
  type Stored,
  unused,
  used,
} from './browser-storage';
import type { StorageItem } from './leveldb';

/** A browser profile, as the import dialog lists it. */
export interface ImportProfile {
  id: string;
  name: string;
  browser: BrowserId;
  browserName: string;
  lastUsed: boolean;
  /** macOS refused to let Koda read this browser's folder. */
  blocked?: boolean;
}

/** A site the import dialog offers. */
export interface ImportSite {
  site: string;
  cookieCount: number;
  lastAccess: number;
  sensitive: Sensitive;
}

/** The sites a profile has cookies for, and the ticket that imports them; or why not. */
export type ImportSites =
  | { ok: true; ticket: string; profile: { name: string; browserName: string }; sites: ImportSite[] }
  | { ok: false; error: string | null };

/** What an import did, in Claude's words; or why it didn't. */
export type ImportResult = { ok: true; messages: string[] } | { ok: false; error: string };

/** A listed profile's sites, kept five minutes for the import that follows, as Claude's ticket. */
interface Ticket {
  id: string;
  page: string;
  profile: Profile;
  hostKeys: Map<string, string[]>;
  expires: number;
}

const TICKET_MS = 5 * 60_000;
/** How long local storage may take: per origin, and in all, as Claude's 15 and 30 seconds. */
const SEED_MS = 15_000;
const SEED_BUDGET_MS = 30_000;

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
  /** The last write of `browser-storage.json`: the next waits for it. */
  private writing: Promise<void> = Promise.resolve();

  constructor(
    private readonly window: () => BrowserWindow | null,
    private readonly tell: (state: BrowserState) => void,
    private readonly paths: BrowserPaths,
    private readonly changed: (keep: KeepCookies) => void = () => {},
  ) {
    this.stored = readFile(paths.stored, 'utf8').then(parseStored, () => parseStored(null));
    // What an earlier setting saved and a quit cut short goes now, and so
    // does the record of imports into the browser that the quit emptied.
    void this.stored
      .then(async (s) => {
        await this.sweep(s.keepCookies);
        if ((await this.stored).imported[MEMORY_PARTITION]) {
          await this.save((now) => {
            const { [MEMORY_PARTITION]: _gone, ...kept } = now.imported;
            return { ...now, imported: kept };
          });
        }
        await this.expire();
      })
      .catch(() => {});
  }

  private readonly tickets = new Map<string, Ticket>();
  private importing = false;

  private browserSession(partition: string) {
    const s = session.fromPartition(partition);
    if (!this.configured.has(s)) {
      this.configured.add(s);
      s.setPermissionRequestHandler((_c, _p, callback) => callback(false));
      s.setPermissionCheckHandler(() => false);
    }
    return s;
  }

  /**
   * Change what `browser-storage.json` keeps and write it. Changes apply in
   * turn to the latest, so two at once both count, and writes go one at a
   * time, each to a file of its own renamed over the old, as Codex writes its
   * config (`write_atomically`): the file is whole whenever it is read, a quit
   * mid-write included. A file that can't be read is the default setting,
   * which would delete every saved browser at the next start.
   */
  private save(change: (now: Stored) => Stored): Promise<void> {
    const before = this.stored;
    const next = before.then(change);
    this.stored = next.catch(() => before);
    const write = this.writing.then(async () => {
      const file = this.paths.stored;
      const temporary = `${file}.${randomUUID()}.tmp`;
      try {
        await writeFile(temporary, storedText(await next));
        await rename(temporary, file);
      } catch (e) {
        await rm(temporary, { force: true }).catch(() => {});
        throw e;
      }
    });
    this.writing = write.catch(() => {});
    return write;
  }

  /** Delete a saved partition: its data, then its folder. */
  private async delete(partition: string) {
    const folder = savedFolder(partition);
    if (!folder || [...this.pages.values()].some((p) => p.partition === partition)) return;
    const s = session.fromPartition(partition);
    await s.clearData().catch(() => {});
    await s.clearAuthCache().catch(() => {});
    await rm(path.join(this.paths.partitions, folder), { recursive: true, force: true }).catch(() => {});
    await this.forget(partition);
  }

  /** Drop the record of what was imported into `partition`. */
  private async forget(partition: string) {
    if (!(await this.stored).imported[partition]) return;
    await this.save((now) => {
      const { [partition]: _gone, ...imported } = now.imported;
      return { ...now, imported };
    });
  }

  /** Imports older than 30 days lose their local storage and their record; their cookies have expired. */
  private async expire() {
    const date = new Date();
    let any = false;
    for (const [partition, list] of Object.entries((await this.stored).imported)) {
      const old = list.filter((i) => expired(i, date));
      if (old.length === 0) continue;
      any = true;
      const origins = old.flatMap((i) => i.origins);
      if (origins.length > 0) await this.browserSession(partition).clearData({ dataTypes: ['localStorage'], origins }).catch(() => {});
    }
    if (!any) return;
    await this.save((now) => {
      const imported: Stored['imported'] = {};
      for (const [partition, list] of Object.entries(now.imported)) {
        const left = list.filter((i) => !expired(i, date));
        if (left.length > 0) imported[partition] = left;
      }
      return { ...now, imported };
    });
  }

  /** Delete the saved partitions `keep` doesn't use. */
  private async sweep(keep: KeepCookies) {
    const names = await readdir(this.paths.partitions).catch(() => [] as string[]);
    for (const name of names) if (unused(name, keep)) await this.delete(`persist:${name}`);
  }

  /** Where cookies are kept: Until quit, Shared or Per thread. */
  async keepCookies(): Promise<KeepCookies> {
    return (await this.stored).keepCookies;
  }

  /**
   * Keep cookies another way: the open pages move to the new place, at the
   * same address, and what the earlier setting saved is deleted.
   */
  async setKeepCookies(sent: unknown): Promise<void> {
    const keep = keepCookies(sent);
    if ((await this.stored).keepCookies === keep) return;
    await this.save((now) => ({ ...now, keepCookies: keep, threads: keep === 'thread' ? now.threads : [] }));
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
      webPreferences: {
        session: this.browserSession(page.partition),
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        // A page that arrives leaves the keyboard where it is, as in Claude's
        // app: someone may be typing the next address. It gets it when it is
        // opened (`go`, `act`), or by a click.
        focusOnNavigation: false,
      },
    });
    const c = view.webContents;
    // Only the web, or the file opened: anything else stays where it is.
    c.on('will-navigate', (event, url) => {
      if (!mayVisit(url, page.file)) event.preventDefault();
    });
    c.on('will-redirect', (event, url) => {
      if (!mayVisit(url, page.file)) event.preventDefault();
    });
    // A page that asks before it is left: Electron shows no question by itself
    // and stays. Chrome's words, and at once, as the page waits for the answer.
    c.on('will-prevent-unload', (event) => {
      const win = this.window();
      if (!win) return;
      const answer = dialog.showMessageBoxSync(win, {
        type: 'question',
        message: 'Leave site?',
        // Which one: a page may leave by itself while its thread isn't on screen.
        detail: `Changes you made on ${URL.parse(c.getURL())?.host || 'this page'} may not be saved.`,
        buttons: ['Leave', 'Cancel'],
        defaultId: 0,
        cancelId: 1,
      });
      if (answer === 0) event.preventDefault();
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

  private snapshot(id: string, page: Page): BrowserState {
    const c = page.view.webContents;
    return {
      id,
      url: c.getURL(),
      title: c.getTitle(),
      canGoBack: c.navigationHistory.canGoBack(),
      canGoForward: c.navigationHistory.canGoForward(),
      loading: c.isLoading(),
    };
  }

  private state(id: string, page: Page) {
    this.tell(this.snapshot(id, page));
  }

  /**
   * A page for pane `id` of a thread, empty until something is opened; or
   * the one it has, as it was left, for a pane drawn again.
   */
  async open(id: unknown, sent: unknown): Promise<(BrowserState & { viewport: Viewport }) | null> {
    if (typeof id !== 'string' || !/^[\w-]{1,64}$/.test(id)) throw new Error('refused: a browser id');
    const who = owner(sent);
    const kept = () => {
      if (!this.held(id, who)) return null;
      const page = this.pages.get(id)!;
      return { ...this.snapshot(id, page), viewport: page.viewport };
    };
    const was = kept();
    if (was) return was;
    if (!this.window()) throw new Error('refused: no window');
    const stored = await this.stored;
    const since = kept();
    if (since) return since;
    const page = { owner: who, partition: partitionFor(stored.keepCookies, who), file: null, rect: null, viewport: 'responsive' } as Page;
    page.view = this.view(id, page);
    this.pages.set(id, page);
    if (stored.keepCookies === 'thread') {
      // Claude keeps 32 threads' browsers; the least recently used go.
      let dropped: string[] = [];
      await this.save((now) => {
        const next = used(now.threads, who.threadId);
        dropped = next.dropped;
        return { ...now, threads: next.threads };
      });
      for (const gone of dropped) await this.delete(partitionFor('thread', { threadId: gone, folder: null }));
    }
    return null;
  }

  /**
   * Whether page `id` is open already for `who`. One open for another thread
   * is refused, not handed over with its address and cookies: the page counts
   * its ids from 1 again when it loads again, so an id alone doesn't say whose
   * pane asks.
   */
  private held(id: string, who: Owner): boolean {
    const page = this.pages.get(id);
    if (!page) return false;
    if (page.owner.threadId !== who.threadId || page.owner.folder !== who.folder) {
      throw new Error('refused: that browser belongs to another thread');
    }
    return true;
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
    // Before it loads: what is typed from here on may be another address.
    page.view.webContents.focus();
    await page.view.webContents.loadURL(url).catch(() => {});
  }

  act(id: unknown, action: unknown): void {
    const c = this.page(id).view.webContents;
    if (action === 'back' || action === 'forward') {
      c.focus();
      if (action === 'back') c.navigationHistory.goBack();
      else c.navigationHistory.goForward();
    } else if (action === 'reload') c.reload();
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
        c.focus();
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
              ? 'This deletes the cookies, sign-ins, and site data the browser saves for every thread in this project. You’ll need to sign in to sites again.'
              : keep === 'thread'
                ? 'This deletes the cookies, sign-ins, and site data saved for this thread’s browser. You’ll need to sign in to sites again.'
                : 'This deletes the cookies, sign-ins, and site data the browser keeps until the app quits, for every thread. You’ll need to sign in to sites again.',
          buttons: ['Clear data', 'Cancel'],
          defaultId: 1,
          cancelId: 1,
        });
        if (answer.response === 0) {
          const s = this.browserSession(page.partition);
          await s.clearData();
          await s.clearAuthCache();
          await this.forget(page.partition);
        }
        return;
      }
      default:
        throw new Error('refused: not a browser action');
    }
  }

  /** The user's browser profiles with cookies, for "Import cookies…". */
  async importProfiles(): Promise<ImportProfile[]> {
    return (await listProfiles()).map((p) =>
      'blocked' in p
        ? { id: `${p.browser}:blocked`, name: 'Last used', browser: p.browser, browserName: p.browserName, lastUsed: true, blocked: true }
        : { id: p.id, name: p.name, browser: p.browser, browserName: p.browserName, lastUsed: p.lastUsed },
    );
  }

  /** Ask the user, as Claude does, before reading which sites they're signed in to. */
  private async allowed(browserName: string, firefox: boolean): Promise<boolean> {
    const reason = `list the sites you’re signed into in ${browserName}`;
    if (process.platform === 'darwin' && systemPreferences.canPromptTouchID()) {
      try {
        await systemPreferences.promptTouchID(reason);
        return true;
      } catch {
        return false;
      }
    }
    const options = {
      type: 'question' as const,
      message: `Let Koda read your ${browserName} logins?`,
      detail: firefox
        ? `Koda will ${reason}.`
        : `Koda will ${reason}. macOS may also ask for your login password to unlock that browser’s saved data.`,
      buttons: ['Continue', 'Cancel'],
      defaultId: 1,
      cancelId: 1,
    };
    const win = this.window();
    const { response } = win ? await dialog.showMessageBox(win, options) : await dialog.showMessageBox(options);
    return response === 0;
  }

  /**
   * The sites profile `profileId` has cookies for, after the user agrees,
   * and a ticket to import some of them into pane `id`'s browser.
   */
  async importSites(id: unknown, profileId: unknown): Promise<ImportSites> {
    const page = this.page(id);
    if (typeof profileId !== 'string') throw new Error('refused: a browser profile');
    if (this.importing) return { ok: false, error: 'Finish the import or pop-up that’s already open first.' };
    this.importing = true;
    try {
      const found = (await listProfiles()).find((p) => ('blocked' in p ? `${p.browser}:blocked` : p.id) === profileId);
      const name = BROWSERS.find((b) => profileId.startsWith(`${b.id}:`))?.name ?? 'the browser';
      if (!found) return { ok: false, error: `Couldn’t find ${name}’s saved cookies on this computer.` };
      if ('blocked' in found) return { ok: false, error: blockedText(found.browserName) };
      if (!(await this.allowed(found.browserName, found.browser === 'firefox'))) return { ok: false, error: null };
      let rows;
      try {
        rows = await withCopy(found.cookies, (db) => hostRows(db, found.browser));
      } catch (e) {
        return { ok: false, error: e instanceof Blocked || isBlocked(e) ? blockedText(found.browserName) : `Couldn’t read ${found.browserName}’s data. Quit ${found.browserName} and try again.` };
      }
      const current = hostOf(page.view.webContents.getURL());
      const sites = sitesOf(rows, current);
      if (sites.length === 0) return { ok: false, error: `${found.browserName} has no saved cookies to import.` };
      const ticket: Ticket = {
        id: randomUUID(),
        page: id as string,
        profile: found,
        hostKeys: new Map(sites.map((s) => [s.site, s.hostKeys])),
        expires: Date.now() + TICKET_MS,
      };
      this.tickets.clear();
      this.tickets.set(ticket.id, ticket);
      return {
        ok: true,
        ticket: ticket.id,
        profile: { name: found.name, browserName: found.browserName },
        sites: sites.map(({ hostKeys: _keys, ...s }) => s),
      };
    } finally {
      this.importing = false;
    }
  }

  /**
   * Import the chosen sites of a ticket into pane `id`'s browser: cookies,
   * then a Chromium profile's local storage. With `keepSignedIn` while
   * Keep cookies is Until quit, Keep cookies becomes Shared first, as
   * Claude's "Keep me signed in between sessions".
   */
  async importRun(id: unknown, ticketId: unknown, chosen: unknown, keepSignedIn: unknown): Promise<ImportResult> {
    const page = this.page(id);
    const ticket = typeof ticketId === 'string' ? this.tickets.get(ticketId) : undefined;
    if (typeof ticketId === 'string') this.tickets.delete(ticketId);
    const sites = Array.isArray(chosen) ? [...new Set(chosen.filter((s): s is string => typeof s === 'string'))] : [];
    if (!ticket || ticket.page !== id || ticket.expires < Date.now() || sites.length === 0 || !sites.every((s) => ticket.hostKeys.has(s))) {
      return { ok: false, error: 'Couldn’t import those sites. Try again.' };
    }
    if (this.importing) return { ok: false, error: 'Finish the import or pop-up that’s already open first.' };
    this.importing = true;
    const { profile } = ticket;
    let key: Buffer | null = null;
    try {
      if (keepSignedIn === true && (await this.keepCookies()) === 'none') await this.setKeepCookies('shared');
      const s = this.browserSession(page.partition);
      if (profile.browser !== 'firefox') {
        try {
          key = await keychainKey(profile.browser);
        } catch (e) {
          const reason = e instanceof KeychainError ? e.reason : 'error';
          return {
            ok: false,
            error:
              reason === 'denied'
                ? `Nothing was imported because macOS didn’t unlock ${profile.browserName}’s cookies. Try again and enter your Mac login password.`
                : reason === 'item_missing'
                  ? `${profile.browserName}’s saved cookies couldn’t be read. Sign in to ${profile.browserName} once and try again.`
                  : `Couldn’t import your ${profile.browserName} cookies. Try again.`,
          };
        }
      }
      const now = Date.now() / 1000;
      const results: Array<{ site: string; imported: number; failed: number }> = [];
      let cookies: Array<{ site: string; set: ReturnType<typeof toCookie>[]; failed: number }>;
      try {
        cookies = await withCopy(profile.cookies, (db) => {
          const version = profile.browser === 'firefox' ? 0 : chromiumVersion(db);
          return sites.map((site) => {
            let failed = 0;
            const set = [];
            for (const row of cookieRows(db, profile.browser, ticket.hostKeys.get(site) ?? [])) {
              if (row.has_expires && row.expires_unix <= now) continue;
              const value = decrypt(row, key, version);
              if (value === null) failed++;
              else set.push(toCookie(row, value, now));
            }
            return { site, set, failed };
          });
        });
      } catch (e) {
        return { ok: false, error: isBlocked(e) ? blockedText(profile.browserName) : `Couldn’t read ${profile.browserName}’s data. Quit ${profile.browserName} and try again.` };
      }
      for (const { site, set, failed } of cookies) {
        let imported = 0;
        let lost = failed;
        for (const c of set) {
          try {
            await s.cookies.set(c);
            imported++;
          } catch {
            lost++;
          }
        }
        results.push({ site, imported, failed: lost });
      }
      const done = results.filter((r) => r.imported > 0).map((r) => r.site);
      // Local storage for the sites whose cookies came; what doesn't fit the time is left.
      let storage = new Map<string, StorageItem[]>();
      try {
        storage = await profileStorage(profile, done);
      } catch {
        // Cookies are what sign a user in; storage that can't be read is left out.
      }
      const seeded = await this.seedAll(s, storage);
      if (s.isPersistent()) {
        await s.cookies.flushStore().catch(() => {});
        s.flushStorageData();
      }
      const record = done.map((site) => ({ site, origins: seeded.filter((o) => under(new URL(o).hostname, site)) }));
      const partition = page.partition;
      await this.save((now) => ({
        ...now,
        imported: { ...now.imported, [partition]: recorded(now.imported[partition] ?? [], record, new Date()) },
      }));
      // The page reloads when its own site came in, so it opens signed in.
      const here = hostOf(page.view.webContents.getURL());
      if (here && done.some((site) => under(here, site))) page.view.webContents.reload();
      return { ok: true, messages: importMessages(results, profile.browserName, seeded.length > 0, savedFolder(page.partition) !== null) };
    } finally {
      key?.fill(0);
      this.importing = false;
    }
  }

  /** Write each origin's local storage into `s`, within the time budget; the origins written. */
  private async seedAll(s: Session, storage: Map<string, StorageItem[]>): Promise<string[]> {
    const done: string[] = [];
    const end = Date.now() + SEED_BUDGET_MS;
    for (const [origin, items] of storage) {
      if (Date.now() >= end || items.length === 0) continue;
      try {
        const left = Math.min(SEED_MS, end - Date.now());
        if ((await seed(s, origin, items, left)) > 0) done.push(origin);
      } catch {
        // An origin that won't take its storage is left without it.
      }
    }
    return done;
  }

  /** The sites imported into pane `id`'s browser, for "Manage imported cookies". */
  async imported(id: unknown): Promise<Array<{ site: string; at: string }>> {
    const page = this.page(id);
    await this.expire();
    return ((await this.stored).imported[page.partition] ?? []).map(({ site, at }) => ({ site, at }));
  }

  /** Remove an imported site from pane `id`'s browser: its cookies and the local storage that came with it. */
  async removeImported(id: unknown, site: unknown): Promise<Array<{ site: string; at: string }>> {
    const page = this.page(id);
    const stored = await this.stored;
    const list = stored.imported[page.partition] ?? [];
    const entry = list.find((i) => i.site === site);
    if (!entry) throw new Error('refused: not an imported site');
    const s = this.browserSession(page.partition);
    for (const c of await s.cookies.get({})) {
      if (!c.domain || !under(c.domain, entry.site)) continue;
      const host = c.domain.replace(/^\./, '');
      await s.cookies.remove(`${c.secure ? 'https' : 'http'}://${host}${c.path ?? '/'}`, c.name).catch(() => {});
    }
    if (entry.origins.length > 0) await s.clearData({ dataTypes: ['localStorage'], origins: entry.origins }).catch(() => {});
    if (s.isPersistent()) await s.cookies.flushStore().catch(() => {});
    const partition = page.partition;
    let left: Imported[] = [];
    await this.save((now) => {
      left = (now.imported[partition] ?? []).filter((i) => i.site !== entry.site);
      const { [partition]: _list, ...rest } = now.imported;
      return { ...now, imported: left.length > 0 ? { ...rest, [partition]: left } : rest };
    });
    const here = hostOf(page.view.webContents.getURL());
    if (here && under(here, entry.site)) page.view.webContents.reload();
    return left.map(({ site: x, at }) => ({ site: x, at }));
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

  /** Close every page: the app's page that opened them is gone (`page-reset.ts`). */
  closeAll(): void {
    for (const id of [...this.pages.keys()]) this.close(id);
  }

  /** Close thread `threadId`'s pages: it was archived or deleted. */
  closeThread(threadId: string): void {
    for (const [id, page] of [...this.pages]) if (page.owner.threadId === threadId) this.close(id);
  }
}

/** A web page's host, or null. */
function hostOf(url: string): string | null {
  try {
    const u = new URL(url);
    return u.protocol === 'http:' || u.protocol === 'https:' ? u.hostname : null;
  } catch {
    return null;
  }
}

const isBlocked = (e: unknown) => ['EPERM', 'EACCES'].includes((e as NodeJS.ErrnoException)?.code ?? '');

/** Claude's words for a browser macOS won't let the app read. */
const blockedText = (browser: string) =>
  `macOS blocked Koda from reading ${browser}’s data. In System Settings, open Privacy & Security, then Files & Folders, and turn on ${browser} under Koda. Then try again.`;

/**
 * Write `items` into `origin`'s local storage in thread `s`, as Claude
 * does: a hidden page, JavaScript off, opens a blank document of that origin
 * that the app itself serves, so nothing reaches the network, and DevTools'
 * DOMStorage writes each item. The number written.
 */
async function seed(s: Session, origin: string, items: readonly StorageItem[], ms: number): Promise<number> {
  const view = new WebContentsView({
    webPreferences: { session: s, sandbox: true, contextIsolation: true, nodeIntegration: false, javascript: false, images: false, webgl: false },
  });
  const c = view.webContents;
  const doc = `${origin}/__koda-import__`;
  let timer: NodeJS.Timeout | undefined;
  const work = (async () => {
    // DevTools has nothing to attach to until the page has loaded something.
    await c.loadURL('about:blank');
    c.debugger.attach('1.3');
    c.debugger.on('message', (_e, method, params: { requestId: string; resourceType: string; request: { url: string } }) => {
      if (method !== 'Fetch.requestPaused') return;
      const answer =
        params.resourceType === 'Document' && params.request.url === doc
          ? c.debugger.sendCommand('Fetch.fulfillRequest', {
              requestId: params.requestId,
              responseCode: 200,
              responseHeaders: [{ name: 'Content-Type', value: 'text/plain' }],
              body: '',
            })
          : c.debugger.sendCommand('Fetch.failRequest', { requestId: params.requestId, errorReason: 'BlockedByClient' });
      answer.catch(() => {});
    });
    await c.debugger.sendCommand('Network.enable');
    await c.debugger.sendCommand('Network.setBypassServiceWorker', { bypass: true });
    await c.debugger.sendCommand('Fetch.enable', { patterns: [{ urlPattern: '*', requestStage: 'Request' }] });
    await c.loadURL(doc);
    if (c.getURL() !== doc) throw new Error('storage page not at its origin');
    await c.debugger.sendCommand('DOMStorage.enable');
    let written = 0;
    for (const { key, value } of items) {
      try {
        await c.debugger.sendCommand('DOMStorage.setDOMStorageItem', { storageId: { securityOrigin: origin, isLocalStorage: true }, key, value });
        written++;
      } catch {
        // An item the page won't take is left out.
      }
    }
    return written;
  })();
  try {
    return await Promise.race([
      work,
      new Promise<number>((_r, reject) => {
        timer = setTimeout(() => reject(new Error('storage timed out')), ms);
      }),
    ]);
  } finally {
    clearTimeout(timer);
    try {
      c.debugger.detach();
    } catch {
      // Already detached.
    }
    c.close();
  }
}
