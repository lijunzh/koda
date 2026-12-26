// Which threads a notification may be about, as Claude Code's desktop app
// notifies: "when a Code session finishes a task and you aren't currently
// viewing that session". The page says which threads are listed (the
// user's own: not a side chat or a sub-agent's, whose turns end inside
// another's) and which are on screen; a notification names its thread and,
// clicked, opens it.

/** What the page says: the threads listed, with their titles, and those on screen. */
export interface Attention {
  titles: Map<string, string>;
  /** Those with a turn under way, as far as the page knows. */
  active: Set<string>;
  viewing: Set<string>;
}

export const NO_ATTENTION: Attention = { titles: new Map(), active: new Set(), viewing: new Set() };

/** What the page sent, checked: `{ threads: [{ id, title, active }], viewing: [id] }`. */
export function attention(sent: unknown): Attention {
  const s = (sent ?? {}) as { threads?: unknown; viewing?: unknown };
  if (!Array.isArray(s.threads) || !Array.isArray(s.viewing)) throw new Error('refused: threads and viewing');
  const titles = new Map<string, string>();
  const active = new Set<string>();
  for (const thread of s.threads) {
    const { id, title, active: works } = (thread ?? {}) as { id?: unknown; title?: unknown; active?: unknown };
    if (typeof id !== 'string' || typeof title !== 'string') throw new Error('refused: a thread is an id and a title');
    titles.set(id, title.slice(0, 200));
    if (works === true) active.add(id);
  }
  const viewing = new Set<string>();
  for (const id of s.viewing) {
    if (typeof id !== 'string') throw new Error('refused: a viewed thread is an id');
    viewing.add(id);
  }
  return { titles, active, viewing };
}

/**
 * What to tell about the threads that have been on screen and aren't now: the
 * server sends this window their status alone, not their turns and requests.
 * It sends every thread's, so one never opened here, a terminal's say, is left
 * out: its own window tells of it.
 */
export class OffScreen {
  /** The threads that have been on screen since the app started. */
  private readonly opened = new Set<string>();

  /**
   * What the page says now. A turn that began before the app connected is known
   * from it alone: the server tells of a status as it changes.
   */
  viewing(now: Attention): void {
    for (const id of now.viewing) {
      this.opened.add(id);
      if (!now.active.has(id)) this.last.delete(id);
      else if (!this.last.has(id)) this.last.set(id, { active: true, waits: false });
    }
  }

  /** What each thread was last said to be doing. */
  private readonly last = new Map<string, { active: boolean; waits: boolean }>();

  /** What `message` says of its thread, if anything. */
  notice(message: { method?: string; params?: Record<string, unknown> }): string | null {
    const id = message.params?.threadId;
    if (message.method !== 'thread/status/changed' || typeof id !== 'string') return null;
    const status = (message.params?.status ?? {}) as { type?: unknown; activeFlags?: unknown };
    const flags = Array.isArray(status.activeFlags) ? status.activeFlags : [];
    const before = this.last.get(id);
    const now = { active: status.type === 'active', waits: flags.length > 0 };
    if (now.active) this.last.set(id, now);
    else this.last.delete(id);
    if (!this.opened.has(id)) return null;
    if (now.waits && !before?.waits) return 'Koda needs your input.';
    return status.type === 'idle' && before?.active ? 'Finished.' : null;
  }
}

/**
 * The notification `body` about thread `thread` should be, as a title and
 * body, or null: only a listed thread, and not one on screen in the window
 * in front.
 */
export function notification(
  now: Attention,
  thread: unknown,
  body: string | null,
  focused: boolean,
): { title: string; body: string } | null {
  if (!body || typeof thread !== 'string') return null;
  const title = now.titles.get(thread);
  if (title === undefined) return null;
  if (focused && now.viewing.has(thread)) return null;
  return { title: title || 'Koda', body };
}
