// The Browser pane, as Claude Code's desktop app has one beside the
// session (Lijun's screenshots, 2026-11-29): a page the person browses,
// with Back, Forward and Reload, an address bar, and a "⋯" of Open in your
// browser, Copy link, Save screenshot, Open HTML file, Viewport, Keep
// cookies, Import cookies (`browser-import.ts`) and Clear browsing data. Claude's can be driven by Claude; Koda's model has no
// browser tools, so this one is the person's.
//
// The main process owns each page, an Electron view laid over the pane's
// place in the window, which the app's page reports. The pages have
// sessions of their own, apart from the app's (in memory, or saved as
// Claude's "Keep cookies" says: `browser-storage.ts`): no preload, no Node,
// sandboxed, every permission refused, and only http and https pages, or a
// file the person picked.

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export type Viewport = 'responsive' | 'mobile' | 'tablet';

/** Claude's sizes for a viewport: the device's, or the pane's. */
export const VIEWPORTS: Record<Exclude<Viewport, 'responsive'>, { width: number; height: number }> = {
  mobile: { width: 375, height: 812 },
  tablet: { width: 768, height: 1024 },
};

/** What the address bar's text opens, or null for none: a URL, `localhost:3000`, or a bare host. */
export function urlFor(typed: string): string | null {
  const text = typed.trim();
  if (!text || /\s/.test(text)) return null;
  const local = /^(localhost|127\.0\.0\.1|\[::1\])(:\d+)?(\/.*)?$/i.test(text);
  const candidate = /^[a-z][a-z0-9+.-]*:/i.test(text) && !local ? text : `${local ? 'http' : 'https'}://${text}`;
  try {
    const url = new URL(candidate);
    return url.protocol === 'http:' || url.protocol === 'https:' ? url.toString() : null;
  } catch {
    return null;
  }
}

/** Whether a page may go to `url`: the web, or a file the person opened. */
export function mayVisit(url: string, file: string | null): boolean {
  try {
    const u = new URL(url);
    if (u.protocol === 'http:' || u.protocol === 'https:') return true;
    return u.protocol === 'file:' && file !== null && decodeURIComponent(u.pathname) === file;
  } catch {
    return false;
  }
}

/** Where the page goes in the pane's rect: all of it, or a device's size, centred. */
export function placed(rect: Rect, viewport: Viewport): Rect {
  if (viewport === 'responsive') return rect;
  const size = VIEWPORTS[viewport];
  const width = Math.min(size.width, rect.width);
  const height = Math.min(size.height, rect.height);
  return {
    x: Math.round(rect.x + (rect.width - width) / 2),
    y: rect.y,
    width,
    height,
  };
}

/** What the page shows the pane: the address and whether it can go back or forward. */
export interface BrowserState {
  id: string;
  url: string;
  title: string;
  canGoBack: boolean;
  canGoForward: boolean;
  loading: boolean;
}
