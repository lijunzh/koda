// Where the Browser pane keeps cookies, as Claude Code's desktop app's
// "Keep cookies" setting does (read from its bundle, 2026-12-01; its
// `launchPreviewStorage`, filed under security):
//
// - **Until quit** (`none`, the default): one session in memory, so cookies,
//   storage and the cache go when the app quits.
// - **Shared** (`shared`): one saved browser for every session in a project.
// - **Per session** (`session`): each session its own saved browser, so
//   sessions never see each other's sign-ins. Claude keeps 32 of them; the
//   oldest go first.
//
// A saved browser is an Electron `persist:` partition: cookies, local
// storage and sign-ins survive a restart, and so does Chromium's cache, as
// in Claude (decided by Lijun, 2026-12-01: "We should follow Claude here").
// Changing the setting deletes what the earlier one saved, and "Clear
// browsing data" deletes the page's own.
import { createHash } from 'node:crypto';

export type KeepCookies = 'none' | 'shared' | 'session';

export const KEEP_COOKIES: readonly KeepCookies[] = ['none', 'shared', 'session'];

/** How many per-session browsers are kept, as Claude keeps 32. */
export const SESSION_BROWSERS_KEPT = 32;

/** The pages' session while nothing is saved: in memory. */
export const MEMORY_PARTITION = 'koda-browser';

const PROJECT = 'koda-browser-project-';
const SESSION = 'koda-browser-session-';

/** Whose page it is: the session's id and its project folder. */
export interface Owner {
  sessionId: string;
  folder: string | null;
}

/** What `browser-storage.json` keeps. */
export interface Stored {
  keepCookies: KeepCookies;
  /** Sessions with a saved browser, the least recently used first. */
  sessions: string[];
}

export const DEFAULT_STORED: Stored = { keepCookies: 'none', sessions: [] };

/** The owner a page sends, checked; anything else is refused. */
export function owner(sent: unknown): Owner {
  const o = (sent ?? {}) as Record<string, unknown>;
  if (typeof o.sessionId !== 'string' || !/^[\w-]{1,128}$/.test(o.sessionId)) throw new Error('refused: a browser belongs to a session');
  if (o.folder !== null && typeof o.folder !== 'string') throw new Error('refused: a session folder');
  return { sessionId: o.sessionId, folder: o.folder };
}

/** The setting sent, checked. */
export function keepCookies(sent: unknown): KeepCookies {
  if (typeof sent === 'string' && (KEEP_COOKIES as readonly string[]).includes(sent)) return sent as KeepCookies;
  throw new Error('refused: Keep cookies is none, shared or session');
}

/** The stored file's text, read; what can't be read is the default. */
export function parseStored(text: string | null): Stored {
  try {
    const o = JSON.parse(text ?? '') as Record<string, unknown>;
    const keep = KEEP_COOKIES.includes(o.keepCookies as KeepCookies) ? (o.keepCookies as KeepCookies) : 'none';
    const sessions = Array.isArray(o.sessions) ? o.sessions.filter((s): s is string => typeof s === 'string' && /^[\w-]{1,128}$/.test(s)) : [];
    return { keepCookies: keep, sessions };
  } catch {
    return { ...DEFAULT_STORED };
  }
}

/** The partition `owner`'s pages use under `keep`. */
export function partitionFor(keep: KeepCookies, who: Owner): string {
  if (keep === 'session') return `persist:${SESSION}${who.sessionId.toLowerCase()}`;
  // A session with no folder has no project to share with: in memory.
  if (keep === 'shared' && who.folder) return `persist:${PROJECT}${createHash('sha256').update(who.folder).digest('hex').slice(0, 16)}`;
  return MEMORY_PARTITION;
}

/** The folder name under `Partitions/` of a saved partition, or null for one in memory. */
export function savedFolder(partition: string): string | null {
  return partition.startsWith('persist:') ? partition.slice('persist:'.length) : null;
}

/**
 * Whether the saved browser in folder `name` is one of Koda's that `keep`
 * doesn't use: the projects' unless Shared, the sessions' unless Per
 * session, so a change deletes what the earlier setting saved.
 */
export function unused(name: string, keep: KeepCookies): boolean {
  if (name.startsWith(PROJECT)) return keep !== 'shared';
  if (name.startsWith(SESSION)) return keep !== 'session';
  return false;
}

/**
 * `sessions` with `id` used now, the most recent last, and the sessions
 * whose browsers go because more than `kept` have one.
 */
export function used(sessions: readonly string[], id: string, kept = SESSION_BROWSERS_KEPT): { sessions: string[]; dropped: string[] } {
  const next = [...sessions.filter((s) => s !== id), id];
  const over = Math.max(0, next.length - kept);
  return { sessions: next.slice(over), dropped: next.slice(0, over) };
}
