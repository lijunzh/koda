// What the main process holds for the app's page goes when the page does.
// Browser views, terminals, file watches, side chats and popped-out panes are
// opened for the page and named by ids it counts itself, from 1 again in a
// new page. A page that loads again (a reload, from a menu or DevTools) or
// whose process ends (a crash, the system killing it) can't close what the
// old one opened: views would stay drawn over the new page, shells would run
// on, and a new Browser pane's `browser-1` would find another session's view.
// So each is let go here, before the new page asks for anything.

/** The app page's `webContents`, as far as this needs it. */
export interface PageContents {
  on(event: 'did-start-navigation', listener: (details: { isMainFrame: boolean; isSameDocument: boolean }) => void): unknown;
  on(event: 'render-process-gone', listener: (event: unknown, details: { reason: string }) => void): unknown;
}

/** Let go of what the page held: Browser views, terminals, watches and the rest. */
export interface PageHeld {
  release(): void;
  /** The page's process ended, for `reason` (Electron's `RenderProcessGoneDetails.reason`). */
  crashed?(reason: string): void;
}

/**
 * Call `held.release` when the page starts a new load or its process goes,
 * and `held.crashed` after it for a process that didn't end cleanly.
 */
export function releaseWithPage(contents: PageContents, held: PageHeld): void {
  contents.on('did-start-navigation', (details) => {
    // A link to `#` in the page is the same document: nothing is gone.
    if (details.isMainFrame && !details.isSameDocument) held.release();
  });
  contents.on('render-process-gone', (_event, details) => {
    held.release();
    if (details.reason !== 'clean-exit') held.crashed?.(details.reason);
  });
}
