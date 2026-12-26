// The side chat, as Claude Code's desktop app has one (Cmd+;, `/btw`): a
// question about the thread that leaves it alone. Underneath it is the
// TUI's `/side`, as Codex's `/side` makes one: a fork of the thread,
// `ephemeral` (never listed) and with Codex's side-conversation
// instructions, deleted when the side chat closes.
//
// The main process makes and deletes it: the instructions go in the fork's
// config, which the relay never takes from the page, and a delete is for
// good, so only a side chat this process made is deleted without asking.
import { SIDE_DEVELOPER_INSTRUCTIONS } from '../protocol/side.gen';

/** Codex's words, for a side chat asked for before the thread's first message. */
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
  thread: { id: string };
}

/** The side chats this window opened, while they last. */
export class SideChats {
  private readonly open = new Map<string, string>();

  /** How many are open. */
  get size(): number {
    return this.open.size;
  }

  /** The thread the side chat `id` was forked from, if it is one of ours. */
  parentOf(id: string): string | undefined {
    return this.open.get(id);
  }

  /**
   * A side chat on `sent.threadId`: its fork, as `thread/fork` answers.
   * As Codex's `/side`: refused before the thread's first message, and the
   * user's own developer instructions kept, with the side ones after them.
   */
  async start(deps: SideChatDeps, sent: unknown): Promise<unknown> {
    const threadId = (sent as { threadId?: unknown } | null)?.threadId;
    if (typeof threadId !== 'string' || !threadId) throw new Error('refused: a side chat needs a threadId');
    const read = (await deps.request('thread/read', { threadId, includeTurns: false })) as {
      thread: { preview?: string };
    };
    if (!read.thread.preview) throw new Error(SIDE_NOT_STARTED);
    const config = (await deps.request('config/read', {}).catch(() => null)) as {
      config?: { developer_instructions?: string };
    } | null;
    const forked = (await deps.request('thread/fork', {
      threadId,
      ephemeral: true,
      config: { developer_instructions: sideInstructions(config?.config?.developer_instructions) },
    })) as Forked;
    this.open.set(forked.thread.id, threadId);
    return forked;
  }

  /** Delete the side chat `sent.threadId`, if this window opened it. */
  async close(deps: SideChatDeps, sent: unknown): Promise<void> {
    const id = (sent as { threadId?: unknown } | null)?.threadId;
    if (typeof id !== 'string' || !this.open.has(id)) throw new Error('refused: not a side chat this window opened');
    this.open.delete(id);
    await deps.request('thread/delete', { threadId: id });
  }

  /**
   * Delete the side chats of thread `parent`: it was archived or deleted.
   * A side chat is its thread's, kept while another thread is shown, so
   * only its thread going (or its tab closing, the page going, quitting)
   * ends it.
   */
  async closeThread(deps: SideChatDeps, parent: string): Promise<void> {
    const ids = [...this.open].filter(([, of]) => of === parent).map(([id]) => id);
    for (const id of ids) this.open.delete(id);
    await Promise.allSettled(ids.map((id) => deps.request('thread/delete', { threadId: id })));
  }

  /** Delete every one still open, as the app quits. */
  async closeAll(deps: SideChatDeps): Promise<void> {
    const ids = [...this.open.keys()];
    this.open.clear();
    await Promise.allSettled(ids.map((id) => deps.request('thread/delete', { threadId: id })));
  }
}
