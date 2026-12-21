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
  if (hours < 48) return hours === 1 ? '1 hour ago' : `${hours} hours ago`;
  return `${Math.floor(hours / 24)} days ago`;
}

/**
 * Koda compacts once a request would reach into the last 15% of the window
 * (`AUTO_COMPACT_THRESHOLD`, 85%, in koda-core): the buffer the Context card
 * reports, used here before the breakdown has come.
 */
const AUTO_COMPACT_SHARE = 0.85;

/**
 * The tokens left before Koda compacts, as Claude Code's Context card says
 * "370K until auto-compact": the window, less the autocompact buffer, less
 * what is used. From the breakdown when there is one, else from the window
 * and the tokens counted.
 */
export function untilAutoCompact(
  context: Pick<ContextBreakdown, 'contextWindow' | 'used' | 'categories'> | null,
  tokens: number | null,
  window: number | null,
): number | null {
  if (context) return Math.max(0, context.contextWindow - context.categories.autocompactBuffer - context.used);
  if (tokens === null || window === null || window <= 0) return null;
  return Math.max(0, Math.floor(window * AUTO_COMPACT_SHARE) - tokens);
}

/**
 * When the session last compacted, in milliseconds, as Claude Code's
 * "Compacted 4 hours ago": the last compaction item's end, else its start,
 * else its turn's start; null when it never has. One that failed or was
 * skipped changed nothing, and one still running hasn't yet, so neither
 * counts.
 */
export function lastCompactedAt(
  turns: ReadonlyArray<{ startedAt: number | null; items: ReadonlyArray<{ type: string; status?: string; startedAtMs?: number; completedAtMs?: number }> }>,
): number | null {
  for (let t = turns.length - 1; t >= 0; t--) {
    const turn = turns[t];
    for (let i = turn.items.length - 1; i >= 0; i--) {
      const item = turn.items[i];
      const changedNothing = item.status === 'failed' || item.status === 'skipped' || item.status === 'inProgress';
      if (item.type !== 'contextCompaction' || changedNothing) continue;
      return item.completedAtMs ?? item.startedAtMs ?? (turn.startedAt !== null ? turn.startedAt * 1000 : null);
    }
  }
  return null;
}

/** One choice in the "Auto-compact at" menu. */
export interface AutoCompactChoice {
  /** The limit in tokens; null is "Auto", Koda's own 85%. */
  limit: number | null;
  label: string;
  checked: boolean;
  /** At or under what is used: it would compact at once ("Would compact now"). */
  wouldCompactNow: boolean;
}

/** Claude's steps under the window: at 1M it offers 500K, 400K and 300K. */
const STEPS = [500_000, 400_000, 300_000, 200_000, 150_000, 100_000, 50_000];

/**
 * The "Auto-compact at" menu, as Claude Code's: Auto, the whole window, and
 * the three steps below it (500K, 400K, 300K for a 1M window). A choice at
 * or under what is used would compact at once; the server never compacts
 * past 90% of the window, as Codex doesn't.
 */
export function autoCompactChoices(window: number, used: number, current: number | null): AutoCompactChoice[] {
  const at = (limit: number) => Math.min(limit, Math.floor(window * 0.9));
  const limits = [window, ...STEPS.filter((step) => step < window).slice(0, 3)];
  // A limit set in config.toml that isn't one of these is shown, in its place.
  if (current !== null && !limits.includes(current)) {
    limits.push(current);
    limits.sort((a, b) => b - a);
  }
  return [
    { limit: null, label: 'Auto', checked: current === null, wouldCompactNow: false },
    ...limits.map((limit) => ({
      limit,
      label: tokenCount(limit),
      checked: current === limit,
      wouldCompactNow: at(limit) <= used,
    })),
  ];
}
