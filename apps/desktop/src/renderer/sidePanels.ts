// A session's side panel, kept while the session isn't on screen: its tabs,
// the one in front, the minimized pane and those popped out, whether the
// panel shows or is expanded, the sub-agent open in its pane, and which plan
// the Plan pane last opened for. Claude Code's desktop app gives each
// session its own panes ("The terminal opens in your session's working
// directory"; "the background work running inside the current session"),
// and a pane makes its view again for each session it shows, so this can't
// live in the component: it lives here, by session id, as the prompt boxes
// do (`drafts.ts`), and goes when the session is deleted or archived.
//
// What the panes run lives on with it: the Terminal's shell (`TerminalPane`
// keeps it, with what it printed, for the pane drawn next) and the
// Browser's page (the main process's, hidden while its pane isn't drawn).
// Either closes when its tab closes, when its session is archived or
// deleted (the main process closes them as it hears so), when the window's
// page loads again (`page-reset.ts`) or when the app quits. There is no cap:
// Claude Code's docs name none, and a shell left running is the user's.
import { useCallback, useSyncExternalStore } from 'react';
import type { Task } from './BackgroundTasks';
import type { RpcMessage } from './bridge';
import type { PaneWindow } from './paneWindow';
import { dockedPane, type PaneKind, type SideState, withoutPane } from './SidePanel';

/** One session's side panel. */
export interface Panel {
  side: SideState;
  /** Whether the panel shows; hidden, its panes are kept (#2039). */
  shown: boolean;
  /** Whether it has the session's width, the conversation set aside. */
  expanded: boolean;
  /** The sub-agent open in its pane, from Background tasks. */
  agent: Task | null;
  /** The proposed plan the Plan pane last opened for: it opens once for each. */
  plan: string | null;
}

export const NO_PANEL: Panel = { side: { tabs: [], active: null }, shown: false, expanded: false, agent: null, plan: null };

/**
 * The popped-out panes whose windows stay open while their session isn't
 * on screen, drawn by the app (`PoppedPanes`) rather than by the session's
 * view: a shell or a file tree needs only the session's id. Changes is
 * drawn from the session's conversation and diffs, which the app follows
 * only while the session is open in a pane, so its window closes when the
 * session is left and the pane is back in the panel when it is shown again.
 */
export const KEPT_POPPED: readonly PaneKind[] = ['terminal', 'files'];

const panels = new Map<string, Panel>();
const watchers = new Map<string, Set<() => void>>();
/** The popped-out panes' windows, by session and pane. */
const windows = new Map<string, Map<PaneKind, PaneWindow>>();
const windowWatchers = new Set<() => void>();
let windowList: ReadonlyArray<{ sessionId: string; kind: PaneKind; window: PaneWindow }> = [];

/** What a pane that runs something does when its tab closes, or its session goes. */
export interface PaneEnd {
  /** Its tab was closed: what it runs stops. */
  closed(sessionId: string): void;
  /** Its session was archived or deleted: the main process stops what it ran; forget it here. */
  forgotten(sessionId: string): void;
}
const ends = new Map<PaneKind, PaneEnd>();

/** Say what ends with a pane of `kind` (the Terminal's shell, the Browser's page). */
export function onPaneEnd(kind: PaneKind, end: PaneEnd): void {
  ends.set(kind, end);
}

/** Session `id`'s side panel: the same object until it changes. */
export function panelOf(id: string): Panel {
  return panels.get(id) ?? NO_PANEL;
}

function notify(id: string) {
  for (const watcher of watchers.get(id) ?? []) watcher();
}

function windowsChanged() {
  windowList = [...windows].flatMap(([sessionId, kinds]) => [...kinds].map(([kind, window]) => ({ sessionId, kind, window })));
  for (const watcher of windowWatchers) watcher();
}

/** The window pane `kind` of session `id` is popped out in, if it is. */
export function poppedWindow(id: string, kind: PaneKind): PaneWindow | undefined {
  return windows.get(id)?.get(kind);
}

/** Pane `kind` of session `id` now has a window of its own. */
export function keepPoppedWindow(id: string, kind: PaneKind, window: PaneWindow): void {
  const kinds = windows.get(id) ?? new Map<PaneKind, PaneWindow>();
  kinds.get(kind)?.close();
  kinds.set(kind, window);
  windows.set(id, kinds);
  windowsChanged();
}

/** Close pane `kind`'s window, if it has one, and forget it. */
function closeWindow(id: string, kind: PaneKind) {
  const kinds = windows.get(id);
  const window = kinds?.get(kind);
  if (!window) return;
  kinds!.delete(kind);
  if (!kinds!.size) windows.delete(id);
  window.close();
  windowsChanged();
}

/** The user closed pane `kind`'s window: the pane docks back in the panel. */
export function poppedWindowClosed(id: string, kind: PaneKind): void {
  const kinds = windows.get(id);
  if (kinds?.delete(kind)) {
    if (!kinds.size) windows.delete(id);
    windowsChanged();
  }
  updatePanel(id, (p) => ({ ...p, side: dockedPane(p.side, kind) }));
}

/** Whether a minimized pane came back to the tab row, or a popped-out one docked. */
function cameBack(before: SideState, after: SideState): boolean {
  return (
    Boolean(before.minimized && !after.minimized && after.tabs.includes(before.minimized.kind)) ||
    (before.popped ?? []).some((kind) => !after.popped?.includes(kind) && after.tabs.includes(kind))
  );
}

/**
 * Change session `id`'s side panel. A pane whose tab closes ends what it
 * runs; one no longer popped out loses its window; and a minimized pane
 * brought back, or a popped-out one docked, shows the hidden panel with it.
 */
export function updatePanel(id: string, change: (panel: Panel) => Panel): void {
  const before = panelOf(id);
  let after = change(before);
  if (after === before) return;
  if (!after.shown && cameBack(before.side, after.side)) after = { ...after, shown: true };
  panels.set(id, after);
  for (const kind of before.side.popped ?? []) if (!after.side.popped?.includes(kind)) closeWindow(id, kind);
  for (const kind of before.side.tabs) if (!after.side.tabs.includes(kind)) ends.get(kind)?.closed(id);
  notify(id);
}

/**
 * Session `id` is no longer on screen: what its view drew goes with it, the
 * rest stays. Changes popped out docks back (its window closes), and the
 * side chat's tab goes, since the side chat closes with the view
 * (`sideChat.ts`).
 */
export function leavePanel(id: string): void {
  if (!panels.has(id)) return;
  updatePanel(id, (p) => {
    let side = p.side;
    for (const kind of side.popped ?? []) if (!KEPT_POPPED.includes(kind)) side = dockedPane(side, kind);
    if (side.tabs.includes('side')) side = withoutPane(side, 'side');
    return side === p.side ? p : { ...p, side };
  });
}

/** Session `id` was archived or deleted: its panel, windows and what its panes ran go. */
export function forgetPanel(id: string): void {
  for (const kind of [...(windows.get(id)?.keys() ?? [])]) closeWindow(id, kind);
  for (const end of ends.values()) end.forgotten(id);
  if (panels.delete(id)) notify(id);
}

/** The server's events: a deleted or archived session's panel goes. */
export function hearForPanels(batch: readonly RpcMessage[]): void {
  for (const message of batch) {
    const id = (message.params as { sessionId?: unknown } | undefined)?.sessionId;
    if (typeof id === 'string' && (message.method === 'session/deleted' || message.method === 'session/archived')) forgetPanel(id);
  }
}

function watchPanel(id: string, watcher: () => void): () => void {
  const set = watchers.get(id) ?? new Set();
  set.add(watcher);
  watchers.set(id, set);
  return () => {
    set.delete(watcher);
    if (!set.size) watchers.delete(id);
  };
}

/** Session `id`'s side panel in a component, and the way to change it. */
export function usePanel(id: string): [Panel, (change: (panel: Panel) => Panel) => void] {
  const panel = useSyncExternalStore(
    useCallback((watcher: () => void) => watchPanel(id, watcher), [id]),
    () => panelOf(id),
  );
  const update = useCallback((change: (panel: Panel) => Panel) => updatePanel(id, change), [id]);
  return [panel, update];
}

/** Every popped-out pane's window, for the app to draw the ones it keeps. */
export function usePoppedWindows(): typeof windowList {
  return useSyncExternalStore(
    useCallback((watcher: () => void) => {
      windowWatchers.add(watcher);
      return () => void windowWatchers.delete(watcher);
    }, []),
    () => windowList,
  );
}

let nextBrowser = 1;
const browserIds = new Map<string, string>();

/**
 * Session `id`'s Browser page, by the id the main process knows it by: the
 * same one each time its pane is drawn, until its tab closes. Counted from 1
 * in each page, as the main process expects (`browser-views.ts`).
 */
export function browserIdOf(id: string): string {
  let browser = browserIds.get(id);
  if (!browser) {
    browser = `browser-${nextBrowser++}`;
    browserIds.set(id, browser);
  }
  return browser;
}

/** Session `id`'s Browser page is gone: a pane drawn next opens another. */
export function dropBrowserId(id: string): string | undefined {
  const browser = browserIds.get(id);
  browserIds.delete(id);
  return browser;
}
