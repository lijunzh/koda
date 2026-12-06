// What the main process holds for the app's page goes when the page does.
// Browser views, terminals, file watches, side chats and popped-out panes are
// opened for the page and named by ids it counts itself, from 1 again in a
// new page. A page that loads again (a reload, from a menu or DevTools) or
// whose process ends (a crash, the system killing it) can't close what the
// old one opened: views would stay drawn over the new page, shells would run
// on, and a new Browser pane's `browser-1` would find another session's view.
// So each is let go here, before the new page asks for anything.
//
// Only once a new page has replaced the old one: `did-navigate`, a main-frame
// load that committed, as a reload from DevTools and "Open again" after a
// crash are. Not when a load starts: Electron says
// `did-start-navigation` before `will-navigate`, so a load the window then
// refuses (`main.ts` allows only the app's own pages), a link or
// `location.href` to a web address, let go of every shell, page and side
// chat of a page that stayed, leaving its panes dead.

/** The app page's `webContents`, as far as this needs it. */
export interface PageContents {
  on(event: 'did-navigate', listener: (event: unknown, url: string) => void): unknown;
  on(event: 'render-process-gone', listener: (event: unknown, details: { reason: string }) => void): unknown;
}

/** Let go of what the page held: Browser views, terminals, watches and the rest. */
export interface PageHeld {
  release(): void;
  /** The page's process ended, for `reason` (Electron's `RenderProcessGoneDetails.reason`). */
  crashed?(reason: string): void;
}

/**
 * Call `held.release` when a new page has replaced the app's or its process
 * goes, and `held.crashed` after it for a process that didn't end cleanly.
 */
export function releaseWithPage(contents: PageContents, held: PageHeld): void {
  // The main frame only, and never for a link to `#` in the page, which is
  // the same document (Electron's `did-navigate-in-page`).
  contents.on('did-navigate', () => held.release());
  contents.on('render-process-gone', (_event, details) => {
    held.release();
    if (details.reason !== 'clean-exit') held.crashed?.(details.reason);
  });
}
