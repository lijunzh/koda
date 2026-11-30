// The main window's size and place, as Claude Code's desktop app has them
// (its bundle, read 2026-11-30): 1200 by 800 the first time, no smaller
// than 600 by 400 (or the smallest display), and where it was left after
// that, maximized or not, as long as that place is on a display still
// connected. Saved when the window closes, beside the app's other data.
import { readFileSync, writeFileSync } from 'node:fs';

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface WindowState {
  bounds: Rect;
  maximized: boolean;
}

/** Claude's first size for its main window. */
export const DEFAULT_SIZE = { width: 1200, height: 800 };
/** Claude's smallest main window. */
export const MIN_SIZE = { width: 600, height: 400 };

const whole = (n: unknown): n is number => typeof n === 'number' && Number.isFinite(n);

/** A saved state, or null when `sent` isn't one. */
export function readState(sent: unknown): WindowState | null {
  const s = sent as { bounds?: Partial<Rect>; maximized?: unknown } | null;
  const b = s?.bounds;
  if (!b || !whole(b.x) || !whole(b.y) || !whole(b.width) || !whole(b.height) || b.width <= 0 || b.height <= 0) return null;
  return { bounds: { x: b.x, y: b.y, width: b.width, height: b.height }, maximized: s?.maximized === true };
}

/** The smallest the window may be: Claude's, or the smallest display's work area. */
export function minimumSize(workAreas: Rect[]): { width: number; height: number } {
  return {
    width: Math.min(MIN_SIZE.width, ...workAreas.map((a) => a.width)),
    height: Math.min(MIN_SIZE.height, ...workAreas.map((a) => a.height)),
  };
}

const overlaps = (a: Rect, b: Rect) => a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y;

/**
 * Where the window opens: where `saved` left it, if that is on one of the
 * displays' `workAreas` (no smaller than the minimum); else Claude's first
 * size, made to fit `primary` and centred there.
 */
export function openingState(saved: WindowState | null, workAreas: Rect[], primary: Rect): WindowState {
  const min = minimumSize(workAreas);
  if (saved && workAreas.some((area) => overlaps(saved.bounds, area))) {
    const { x, y, width, height } = saved.bounds;
    return { bounds: { x, y, width: Math.max(width, min.width), height: Math.max(height, min.height) }, maximized: saved.maximized };
  }
  const width = Math.min(DEFAULT_SIZE.width, primary.width);
  const height = Math.min(DEFAULT_SIZE.height, primary.height);
  return {
    bounds: {
      x: Math.round(primary.x + (primary.width - width) / 2),
      y: Math.round(primary.y + (primary.height - height) / 2),
      width,
      height,
    },
    maximized: false,
  };
}

/** The state saved in `file`, or null. */
export function loadState(file: string): WindowState | null {
  try {
    return readState(JSON.parse(readFileSync(file, 'utf8')));
  } catch {
    return null;
  }
}

/** Save `state` in `file`; a failure only loses it. */
export function saveState(file: string, state: WindowState): void {
  try {
    writeFileSync(file, JSON.stringify(state));
  } catch {
    // The next window opens where Claude's would.
  }
}
