// ↑/↓ through earlier prompts and Ctrl+R to search them, in the prompt box,
// as Claude Code's prompt box recalls them (the TUI and Codex do the same
// with the same file, `history.jsonl`). ↑ on the first line steps back,
// ↓ on the last line steps forward, past the newest back to what was being
// typed; typing ends the walk.

/** Where a walk through the history stands: the entry shown, and what was typed before it began. */
export interface Recall {
  index: number | null;
  draft: string;
}

export const NO_RECALL: Recall = { index: null, draft: '' };

/** Whether the cursor at `at` is on `text`'s first line. */
export const onFirstLine = (text: string, at: number) => !text.slice(0, at).includes('\n');
/** Whether the cursor at `at` is on `text`'s last line. */
export const onLastLine = (text: string, at: number) => !text.slice(at).includes('\n');

/** The entries ↑ walks: oldest first, a repeat of the one before it left out. */
export function walkable(entries: readonly string[]): string[] {
  return entries.filter((entry, i) => i === 0 || entry !== entries[i - 1]);
}

/** ↑: the entry before the one shown, or the newest; null when there is nothing older. */
export function recallUp(entries: readonly string[], recall: Recall, typed: string): { recall: Recall; text: string } | null {
  const list = walkable(entries);
  const index = recall.index === null ? list.length - 1 : recall.index - 1;
  if (index < 0 || index >= list.length) return null;
  return { recall: { index, draft: recall.index === null ? typed : recall.draft }, text: list[index] };
}

/** ↓: the entry after the one shown, or back to what was typed; null when not walking. */
export function recallDown(entries: readonly string[], recall: Recall): { recall: Recall; text: string } | null {
  if (recall.index === null) return null;
  const list = walkable(entries);
  const index = recall.index + 1;
  if (index >= list.length) return { recall: NO_RECALL, text: recall.draft };
  return { recall: { ...recall, index }, text: list[index] };
}

/** Ctrl+R: the entries holding `query`, case aside, newest first, each once. */
export function searchHistory(entries: readonly string[], query: string, limit = 50): string[] {
  const needle = query.trim().toLowerCase();
  const seen = new Set<string>();
  const found: string[] = [];
  for (let i = entries.length - 1; i >= 0 && found.length < limit; i--) {
    const entry = entries[i];
    if (seen.has(entry) || (needle && !entry.toLowerCase().includes(needle))) continue;
    seen.add(entry);
    found.push(entry);
  }
  return found;
}
