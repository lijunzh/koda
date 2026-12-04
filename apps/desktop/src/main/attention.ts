// Which sessions a notification may be about, as Claude Code's desktop app
// notifies: "when a Code session finishes a task and you aren't currently
// viewing that session". The page says which sessions are listed (the
// user's own: not a side chat or a sub-agent's, whose turns end inside
// another's) and which are on screen; a notification names its session and,
// clicked, opens it.

/** What the page says: the sessions listed, with their titles, and those on screen. */
export interface Attention {
  titles: Map<string, string>;
  viewing: Set<string>;
}

export const NO_ATTENTION: Attention = { titles: new Map(), viewing: new Set() };

/** What the page sent, checked: `{ sessions: [{ id, title }], viewing: [id] }`. */
export function attention(sent: unknown): Attention {
  const s = (sent ?? {}) as { sessions?: unknown; viewing?: unknown };
  if (!Array.isArray(s.sessions) || !Array.isArray(s.viewing)) throw new Error('refused: sessions and viewing');
  const titles = new Map<string, string>();
  for (const session of s.sessions) {
    const { id, title } = (session ?? {}) as { id?: unknown; title?: unknown };
    if (typeof id !== 'string' || typeof title !== 'string') throw new Error('refused: a session is an id and a title');
    titles.set(id, title.slice(0, 200));
  }
  const viewing = new Set<string>();
  for (const id of s.viewing) {
    if (typeof id !== 'string') throw new Error('refused: a viewed session is an id');
    viewing.add(id);
  }
  return { titles, viewing };
}

/**
 * The notification `body` about session `session` should be, as a title and
 * body, or null: only a listed session, and not one on screen in the window
 * in front.
 */
export function notification(
  now: Attention,
  session: unknown,
  body: string | null,
  focused: boolean,
): { title: string; body: string } | null {
  if (!body || typeof session !== 'string') return null;
  const title = now.titles.get(session);
  if (title === undefined) return null;
  if (focused && now.viewing.has(session)) return null;
  return { title: title || 'Koda', body };
}
