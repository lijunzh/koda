// A side-panel pane in a window of its own, as Claude Code's app pops a
// pane such as the diff or terminal out "to work across screens, and dock
// it back when you're done". The window is a blank page of the app's own
// (`about:blank`, opened by this page, so it is this page's to draw in):
// the pane stays part of this page's React tree, drawn there through a
// portal, with the session's state and the app's bridge as before. The
// window has no bridge of its own; the main process lets this page open
// only such windows.
import { guardDrops } from './dropGuard';

export interface PaneWindow {
  /** The window's own `window`. */
  view: Window;
  /** Where the pane is drawn. */
  root: HTMLElement;
  /** Close the window without telling `onClosed`. */
  close(): void;
}

/** The window name the main process lets the page open, for `kind` of session `id`. */
export const paneWindowName = (id: string, kind: string) => `koda-pane-${id}-${kind}`;

/**
 * Open a pane's window, titled `title`, with the app's styles and theme.
 * `onClosed` hears the user close it. `null` if no window opened.
 */
export function openPaneWindow(name: string, title: string, onClosed: () => void): PaneWindow | null {
  const view = window.open('about:blank', name, 'width=760,height=560');
  if (!view) return null;
  const doc = view.document;
  doc.title = title;
  // The app's stylesheets, by their full address: a blank page has no base.
  for (const node of Array.from(document.head.querySelectorAll('link[rel="stylesheet"], style'))) {
    const copy = doc.importNode(node, true) as HTMLElement;
    if (node.tagName === 'LINK') copy.setAttribute('href', (node as HTMLLinkElement).href);
    doc.head.appendChild(copy);
  }
  // The theme and width the app's root says, kept as they change.
  const mirror = () => {
    for (const { name: attr, value } of Array.from(document.documentElement.attributes)) {
      doc.documentElement.setAttribute(attr, value);
    }
    doc.body.className = `${document.body.className} pane-window`.trim();
  };
  mirror();
  const watch = new MutationObserver(mirror);
  watch.observe(document.documentElement, { attributes: true });
  const root = doc.createElement('div');
  root.className = 'pane-window-root';
  doc.body.appendChild(root);
  // A drop on the pane's window is refused there as in the app's
  // (`dropGuard.ts`); the window goes with its listeners.
  guardDrops(view);

  let closed = false;
  const gone = () => {
    if (closed) return;
    closed = true;
    watch.disconnect();
    clearInterval(poll);
    onClosed();
  };
  // Closed by the user: its page goes, or (should that not be heard) its
  // `closed` turns true.
  view.addEventListener('pagehide', gone);
  const poll = setInterval(() => view.closed && gone(), 500);
  return {
    view,
    root,
    close: () => {
      closed = true;
      watch.disconnect();
      clearInterval(poll);
      view.close();
    },
  };
}
