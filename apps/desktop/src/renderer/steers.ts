// Messages added to a running turn (`turn/steer`), kept until the model has
// them. A turn that is stopped or fails drops those it hadn't taken yet; the
// prompt box gets them back with what was attached, as the TUI's does.
import type { Attachment, Mentioned } from './attach';
import type { Comment } from './comments';
import type { TurnView } from './transcript';

export interface SentSteer {
  /** The `clientUserMessageId` it went with. */
  id: string;
  turnId: string;
  text: string;
  /** The comments that went with it. */
  comments?: Comment[];
  /** What was attached to it, and the files `@` put in its text. */
  attachments?: Attachment[];
  mentions?: Mentioned[];
}

export interface Settled {
  /** Still on their way: the turn runs and hasn't taken them. */
  waiting: SentSteer[];
  /** The turn ended without them, oldest first. */
  dropped: SentSteer[];
}

/** Sort the steers sent by what `turns` shows became of them. */
export function settle(sent: readonly SentSteer[], turns: readonly TurnView[]): Settled {
  const waiting: SentSteer[] = [];
  const dropped: SentSteer[] = [];
  for (const steer of sent) {
    const turn = turns.find((t) => t.id === steer.turnId);
    // A turn this transcript doesn't show (another session's) says nothing yet.
    if (!turn) waiting.push(steer);
    else if (turn.items.some((item) => item.type === 'userMessage' && item.clientUserMessageIds.includes(steer.id))) continue;
    else if (turn.status === 'inProgress') waiting.push(steer);
    else dropped.push(steer);
  }
  return { waiting, dropped };
}

/** The prompt box with `dropped` back in front of what is typed in it. */
export function withDropped(dropped: readonly string[], draft: string): string {
  const joined = dropped.filter(Boolean).join('\n\n');
  if (!joined) return draft;
  return draft.trim() ? `${joined}\n\n${draft}` : joined;
}

/** Whether the server refused a message because the turn takes none: a compaction or a review. */
export function takesNone(e: unknown): boolean {
  return (e as Error).message.includes('cannot steer a');
}

/** An id for a steer, the server's to echo. */
export function steerId(turnId: string): string {
  return `${turnId}-steer-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;
}
