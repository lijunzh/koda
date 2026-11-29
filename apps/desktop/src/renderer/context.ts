// The Context card's rows: what fills the session's context window, by
// category, from `session/context/read`, laid out as Claude Code's desktop
// app lays out its Context card.
import type { ContextBreakdown, ContextCategories } from '../protocol/types.gen';

export interface ContextRow {
  key: keyof ContextCategories;
  label: string;
  tokens: number;
  /** Its share of the window, as "3.7%"; a dash for what isn't in the window. */
  share: string;
  /** The dot's colour, a CSS value. */
  colour: string;
  /** In the window: drawn on the bar. */
  inWindow: boolean;
  /** Counted but not loaded, shown greyed. */
  deferred?: boolean;
}

const grey = 'var(--muted)';

/** The rows in Claude Code's order: what fills the window, then the room left. */
const ROWS: readonly [keyof ContextCategories, string, string][] = [
  ['messages', 'Messages', 'var(--blue)'],
  ['systemTools', 'System tools', 'var(--orange)'],
  ['mcpTools', 'MCP tools', 'var(--green)'],
  ['systemPrompt', 'System prompt', grey],
  ['skills', 'Skills', grey],
  ['memoryFiles', 'Memory files', grey],
  ['mcpServerInstructions', 'MCP server instructions', grey],
  ['sinceLastUpdate', 'Since last update', grey],
  ['autocompactBuffer', 'Autocompact buffer', 'color-mix(in srgb, var(--muted) 45%, transparent)'],
  ['freeSpace', 'Free space', 'var(--raised)'],
];

/** 12345 as "12.3K" and 1000000 as "1M", as Claude Code's Context card counts tokens. */
export function tokenCount(n: number): string {
  const short = (v: number, unit: string) => `${v.toFixed(1).replace(/\.0$/, '')}${unit}`;
  if (n >= 1_000_000) return short(n / 1_000_000, 'M');
  if (n >= 1000) return short(n / 1000, 'K');
  return String(n);
}

/** `tokens` as a share of `window`, to a tenth of a percent. */
export function share(tokens: number, window: number): string {
  return window > 0 ? `${((tokens * 100) / window).toFixed(1)}%` : '0.0%';
}

/** The header's "11% used". */
export function usedPercent(context: ContextBreakdown): number {
  return context.contextWindow > 0 ? Math.round((context.used * 100) / context.contextWindow) : 0;
}

/**
 * Every row the card shows. Since last update only when a reply came after
 * the measure (Koda measures afresh on each call, so it rarely has one); a
 * deferred row only when something is deferred.
 */
export function contextRows(context: ContextBreakdown): ContextRow[] {
  const c = context.categories;
  const rows: ContextRow[] = ROWS.filter(([key]) => key !== 'sinceLastUpdate' || c.sinceLastUpdate > 0).map(
    ([key, label, colour]) => ({
      key,
      label,
      tokens: c[key],
      share: share(c[key], context.contextWindow),
      colour,
      inWindow: key !== 'autocompactBuffer' && key !== 'freeSpace',
    }),
  );
  if (c.mcpToolsDeferred > 0) {
    rows.push({
      key: 'mcpToolsDeferred',
      label: 'MCP tools (deferred)',
      tokens: c.mcpToolsDeferred,
      share: '—',
      colour: 'var(--raised)',
      inWindow: false,
      deferred: true,
    });
  }
  return rows;
}

/** A memory file's path as its row shows it: within the session's folder, from there; else its folder and name. */
export function shownPath(path: string, folder: string | null): string {
  if (folder && path.startsWith(`${folder}/`)) return path.slice(folder.length + 1);
  const parts = path.split('/').filter(Boolean);
  return parts.length > 2 ? `…/${parts.slice(-2).join('/')}` : path;
}

/** How long ago the card was read, as "just now" or "3 min ago". */
export function updatedAgo(ms: number): string {
  const minutes = Math.floor(ms / 60_000);
  if (minutes < 1) return 'just now';
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  return hours === 1 ? '1 hour ago' : `${hours} hours ago`;
}
