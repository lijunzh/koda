// What was typed, for ↑/↓ and Ctrl+R in the prompt box, as Claude Code's
// prompt box recalls and searches it. Kept where Koda's TUI keeps it, in
// Codex's record (`~/.config/koda/history.jsonl`, as Codex keeps
// `~/.codex/history.jsonl`): one JSON object a line,
// `{"session_id", "ts", "text"}`, so the app and the TUI share one history.
// The TUI caps the file (500 entries, cut back past 600); the app appends
// and reads. The main process does both: the page can't touch files.
import { appendFile, readFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

/** The entries kept for the prompt box: the newest this many, as the TUI keeps. */
export const MAX_ENTRIES = 500;

/** `history.jsonl` in Koda's config folder: `$XDG_CONFIG_HOME/koda`, else `~/.config/koda`. */
export function historyFile(env: NodeJS.ProcessEnv = process.env): string {
  const config = env.XDG_CONFIG_HOME || path.join(env.HOME || os.homedir(), '.config');
  return path.join(config, 'koda', 'history.jsonl');
}

/** What was typed, oldest first, the newest {@link MAX_ENTRIES}; none when there is no file. */
export async function readHistory(file: string): Promise<string[]> {
  let text: string;
  try {
    text = await readFile(file, 'utf8');
  } catch {
    return [];
  }
  const entries: string[] = [];
  for (const line of text.split('\n')) {
    if (!line.trim()) continue;
    try {
      const entry = JSON.parse(line) as { text?: unknown };
      if (typeof entry.text === 'string' && entry.text.trim()) entries.push(entry.text);
    } catch {
      // A line cut short by a crash: the rest still read.
    }
  }
  return entries.slice(-MAX_ENTRIES);
}

/**
 * Add what was typed in session `sessionId`. One line, appended whole, as
 * the TUI and Codex append theirs; the file is the owner's alone.
 */
export async function appendHistory(file: string, sent: unknown, now: () => number = Date.now): Promise<void> {
  const entry = sent as { sessionId?: unknown; text?: unknown } | null;
  if (!entry || typeof entry.text !== 'string' || !entry.text.trim()) return;
  const line = JSON.stringify({
    session_id: typeof entry.sessionId === 'string' ? entry.sessionId : '',
    ts: Math.floor(now() / 1000),
    text: entry.text,
  });
  await appendFile(file, `${line}\n`, { encoding: 'utf8', mode: 0o600 });
}
