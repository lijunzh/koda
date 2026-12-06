// The side chat, as Claude Code's desktop app has one (Cmd+;, `/btw`): a
// question about the session that leaves it alone. Underneath it is the
// TUI's `/side`, as Codex's `/side` makes one: a fork of the session,
// `ephemeral` (never listed) and with Codex's side-conversation
// instructions, deleted when the side chat closes.
//
// The main process makes and deletes it: the instructions go in the fork's
// config, which the relay never takes from the page, and a delete is for
// good, so only a side chat this process made is deleted without asking.
import { SIDE_DEVELOPER_INSTRUCTIONS } from '../protocol/side.gen';

/** Codex's words, for a side chat asked for before the session's first message. */
export const SIDE_NOT_STARTED =
  'A side chat is unavailable until the conversation has started. Send a message first, then try again.';

/**
 * A side chat's `developer_instructions`: the user's own, then Codex's side
 * instructions, as `koda_protocol::side::side_developer_instructions` and
 * Codex's `SideConversationPolicy::instructions` extend them.
 */
export function sideInstructions(existing: string | undefined | null): string {
  const own = existing?.trim();
  return own ? `${own}\n\n${SIDE_DEVELOPER_INSTRUCTIONS}` : SIDE_DEVELOPER_INSTRUCTIONS;
}

export interface SideChatDeps {
  request(method: string, params: unknown): Promise<unknown>;
}

interface Forked {
  session: { id: string };
}

/** The side chats this window opened, while they last. */
export class SideChats {
  private readonly open = new Map<string, string>();

  /** How many are open. */
  get size(): number {
    return this.open.size;
  }

  /** The session the side chat `id` was forked from, if it is one of ours. */
  parentOf(id: string): string | undefined {
    return this.open.get(id);
  }

  /**
   * A side chat on `sent.sessionId`: its fork, as `session/fork` answers.
   * As Codex's `/side`: refused before the session's first message, and the
   * user's own developer instructions kept, with the side ones after them.
   */
  async start(deps: SideChatDeps, sent: unknown): Promise<unknown> {
    const sessionId = (sent as { sessionId?: unknown } | null)?.sessionId;
    if (typeof sessionId !== 'string' || !sessionId) throw new Error('refused: a side chat needs a sessionId');
    const read = (await deps.request('session/read', { sessionId, includeTurns: false })) as {
      session: { preview?: string };
    };
    if (!read.session.preview) throw new Error(SIDE_NOT_STARTED);
    const config = (await deps.request('config/read', {}).catch(() => null)) as {
      config?: { developer_instructions?: string };
    } | null;
    const forked = (await deps.request('session/fork', {
      sessionId,
      ephemeral: true,
      config: { developer_instructions: sideInstructions(config?.config?.developer_instructions) },
    })) as Forked;
    this.open.set(forked.session.id, sessionId);
    return forked;
  }

  /** Delete the side chat `sent.sessionId`, if this window opened it. */
  async close(deps: SideChatDeps, sent: unknown): Promise<void> {
    const id = (sent as { sessionId?: unknown } | null)?.sessionId;
    if (typeof id !== 'string' || !this.open.has(id)) throw new Error('refused: not a side chat this window opened');
    this.open.delete(id);
    await deps.request('session/delete', { sessionId: id });
  }

  /**
   * Delete the side chats of session `parent`: it was archived or deleted.
   * A side chat is its session's, kept while another session is shown, so
   * only its session going (or its tab closing, the page going, quitting)
   * ends it.
   */
  async closeSession(deps: SideChatDeps, parent: string): Promise<void> {
    const ids = [...this.open].filter(([, of]) => of === parent).map(([id]) => id);
    for (const id of ids) this.open.delete(id);
    await Promise.allSettled(ids.map((id) => deps.request('session/delete', { sessionId: id })));
  }

  /** Delete every one still open, as the app quits. */
  async closeAll(deps: SideChatDeps): Promise<void> {
    const ids = [...this.open.keys()];
    this.open.clear();
    await Promise.allSettled(ids.map((id) => deps.request('session/delete', { sessionId: id })));
  }
}
