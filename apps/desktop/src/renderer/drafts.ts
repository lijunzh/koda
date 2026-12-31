// A thread's prompt box, kept while the thread isn't on screen: what is
// typed and attached, the comments that go with it (`comments.ts`), the
// prompts queued with ⌘↩, the messages added to a running turn, and why the
// last send failed. Claude Code's desktop app
// keeps a thread's draft and queue when you switch to another thread and
// back. A pane makes its composer again for each thread it shows, so this
// state can't live in the component: it lives here, by thread id, and goes
// when the thread is deleted or archived. Words and comments not sent are
// stored for the app's next start, too.
// The box on a project's page is kept here as well, as `project:<id>`.
//
// A queued prompt still goes when its thread's turn ends while another
// thread is on screen. Each thread in Claude Code's desktop app runs on
// its own whether or not you look at it, and what you queued in it is that
// thread's next message, not the window's; holding it until you came back
// would leave a thread you left working idle instead.
import { type SetStateAction, useCallback, useSyncExternalStore } from 'react';
import type { Turn, UserInput } from '../protocol/types.gen';
import type { Attachment, Mentioned } from './attach';
import type { RpcMessage } from './bridge';
import { added, type Comment, commentInput, type Commented, labelOf, placed, withoutFiles } from './comments';
import { type SentSteer, withDropped } from './steers';
import { storedByThread } from './stored';

/** A prompt queued for after the running turn: what shows, and what goes. */
export interface Queued {
  id: number;
  text: string;
  /** The prompt's parts, with what was attached to it when it was queued. */
  input: UserInput[];
  /** A command, which the thread's prompt box runs; its text isn't for the model. */
  command?: boolean;
  /** The comments that go ahead of it, on the lines they are on when it goes. */
  comments?: Comment[];
  /** What was attached to it, and the files `@` put in its text, for the box if it comes back. */
  attachments?: Attachment[];
  mentions?: Mentioned[];
  /** What of its text was dictated (`dictatedText.ts`). */
  dictated?: string[];
}

/** A message sent or queued, as the box had it. */
export type Held = Pick<Queued, 'text' | 'comments' | 'attachments' | 'mentions' | 'dictated'>;

/** What the list above the box calls `held`: its comments and text, or else what is attached. */
export function heldLabel(held: Held): string {
  return labelOf(held.comments ?? [], held.text || (held.attachments ?? []).map((a) => a.name).join(', '));
}

/** One thread's prompt box. */
export interface Draft extends Commented {
  text: string;
  /** What was dictated into it since it was empty (`dictatedText.ts`). */
  dictated: string[];
  attachments: Attachment[];
  mentions: Mentioned[];
  queued: Queued[];
  steers: SentSteer[];
  error: string | null;
}

export const EMPTY_DRAFT: Draft = { text: '', dictated: [], attachments: [], mentions: [], queued: [], steers: [], comments: [], commenting: null, error: null };

/**
 * A box as it is stored for the next start: its words and comments. A queued
 * prompt goes back in the box, as when a turn is stopped: its turn may end
 * while the app is closed. What was attached doesn't: the main process lets
 * the page send only the files picked in this run.
 */
function toStore(draft: Draft): Draft | null {
  const { text, dictated, comments, commenting } = withQueuedBack(draft);
  if (!text && !comments.length && !commenting) return null;
  return { ...EMPTY_DRAFT, text, dictated, comments: comments.map(withoutFiles), commenting: withoutFiles(commenting) };
}

/** The boxes that go with the app: a side chat's, whose fork quitting deletes. */
const passing = new Set<string>();

/** Don't store box `key`. */
export function neverStore(key: string): void {
  passing.add(key);
}

const stored = storedByThread('koda.drafts', toStore);
// One that an earlier version stored may lack a field.
const drafts = new Map<string, Draft>(stored.load().map(([key, draft]) => [key, { ...EMPTY_DRAFT, ...draft }]));
const watchers = new Map<string, Set<() => void>>();
/** How many prompt boxes show each thread now. */
const shown = new Map<string, number>();
/** Threads whose next queued prompt is being sent from here. */
const sending = new Set<string>();
let nextQueued = 1;

/** An id for a queued prompt, unique in the window. */
export function queuedId(): number {
  return nextQueued++;
}

/** Thread `key`'s prompt box: the same object until it changes. */
export function draftOf(key: string): Draft {
  return drafts.get(key) ?? EMPTY_DRAFT;
}

function emptied(draft: Draft): boolean {
  return !draft.text && !draft.attachments.length && !draft.mentions.length && !draft.queued.length && !draft.steers.length && !draft.comments.length && !draft.commenting && !draft.error;
}

/** Change thread `key`'s prompt box; one left empty isn't kept. */
export function editDraft(key: string, change: (draft: Draft) => Draft): void {
  const before = draftOf(key);
  const changed = change(before);
  if (changed === before) return;
  // An empty box holds nothing that was dictated.
  const after = changed.text || !changed.dictated.length ? changed : { ...changed, dictated: [] };
  // Again at the end: the ones not stored any more are the longest untouched.
  drafts.delete(key);
  if (!emptied(after)) drafts.set(key, after);
  stored.save(new Map([...drafts].filter(([id]) => !passing.has(id))));
  for (const watcher of watchers.get(key) ?? []) watcher();
}

/** Threads whose box takes over what was being typed in another, until it shows: the cursor goes behind it. */
export const carriedOver = new Set<string>();

const droppedWatchers = new Set<(key: string) => void>();

/** Call `watcher` for each prompt box that goes. */
export function onDropped(watcher: (key: string) => void): void {
  droppedWatchers.add(watcher);
}

/** Thread `key`'s prompt box goes: the thread was deleted or archived, or the box was never to be kept. */
export function dropDraft(key: string): void {
  for (const watcher of droppedWatchers) watcher(key);
  if (drafts.has(key)) editDraft(key, () => EMPTY_DRAFT);
}

function watchDraft(key: string, watcher: () => void): () => void {
  const set = watchers.get(key) ?? new Set();
  set.add(watcher);
  watchers.set(key, set);
  return () => {
    set.delete(watcher);
    if (!set.size) watchers.delete(key);
  };
}

/**
 * A prompt box shows thread `key`: it sends the queue itself as it sees
 * the turn end. Returns the way to say it no longer does.
 */
export function showDraft(key: string): () => void {
  shown.set(key, (shown.get(key) ?? 0) + 1);
  return () => {
    const left = (shown.get(key) ?? 1) - 1;
    if (left > 0) shown.set(key, left);
    else shown.delete(key);
  };
}

/** Thread `key`'s prompt box in a component, and the way to change it. */
export function useDraft(key: string): [Draft, (change: (draft: Draft) => Draft) => void] {
  const draft = useSyncExternalStore(
    useCallback((watcher: () => void) => watchDraft(key, watcher), [key]),
    () => draftOf(key),
  );
  const edit = useCallback((change: (draft: Draft) => Draft) => editDraft(key, change), [key]);
  return [draft, edit];
}

/** A setter for one field of a draft, as `useState`'s takes a value or a change. */
export function fieldSetter<K extends keyof Draft>(edit: (change: (d: Draft) => Draft) => void, field: K) {
  return (value: SetStateAction<Draft[K]>) =>
    edit((d) => {
      const next = typeof value === 'function' ? (value as (now: Draft[K]) => Draft[K])(d[field]) : value;
      return next === d[field] ? d : { ...d, [field]: next };
    });
}

/** `first`, then those of `then` whose file isn't in it. */
function byPath<T extends { path: string }>(first: readonly T[], then: readonly T[]): T[] {
  const all = new Map<string, T>();
  for (const one of [...first, ...then]) if (!all.has(one.path)) all.set(one.path, one);
  return [...all.values()];
}

/** The box with messages that didn't go back in front of what is in it, each with its comments and what was attached. */
export function withBack(draft: Draft, back: readonly Held[]): Draft {
  if (!back.length) return draft;
  return {
    ...draft,
    text: withDropped(back.map((held) => held.text), draft.text),
    dictated: [...back.flatMap((held) => held.dictated ?? []), ...draft.dictated],
    comments: [...back.flatMap((held) => held.comments ?? []), ...draft.comments],
    attachments: byPath(back.flatMap((held) => held.attachments ?? []), draft.attachments),
    mentions: byPath(back.flatMap((held) => held.mentions ?? []), draft.mentions),
  };
}

/** The queued prompts back in the box, as a stopped turn gives them back. */
export function withQueuedBack(draft: Draft): Draft {
  return draft.queued.length ? { ...withBack(draft, draft.queued), queued: [] } : draft;
}

/**
 * Take thread `key`'s comments to send them, the one being written with
 * them: as the box holds them now, since one may have come from Files.
 */
export function takeComments(key: string): Comment[] {
  const { comments } = added(draftOf(key));
  editDraft(key, (d) => (d.comments.length || d.commenting ? { ...d, comments: [], commenting: null } : d));
  return comments;
}

/** How each prompt box on screen sends its comments, by thread. */
const senders = new Map<string, () => void>();

/** Thread `key`'s prompt box sends with `send`. Returns the way to say it no longer does. */
export function onSendComments(key: string, send: () => void): () => void {
  senders.set(key, send);
  return () => {
    if (senders.get(key) === send) senders.delete(key);
  };
}

/**
 * Send thread `key`'s comments now, with what is typed. Without its prompt
 * box on screen (Files in a window of its own), they wait in it.
 */
export function sendComments(key: string): void {
  editDraft(key, added);
  senders.get(key)?.();
}

/** What sending a thread's queue off screen needs from the server. */
export interface QueueDeps {
  /** Thread `threadId`'s turns, the running one's state laid over them. */
  turns(threadId: string): Promise<readonly Turn[]>;
  /** Start a turn in thread `threadId` with `input`. */
  start(threadId: string, input: UserInput[]): Promise<unknown>;
  /** The text of a file of thread `threadId`'s folder. */
  read(threadId: string, path: string): Promise<string>;
}

/** What queued prompt `next` sends, as its files are now; `read` gives a file's text. */
export async function queuedInput(next: Queued, read: (path: string) => Promise<string>): Promise<UserInput[]> {
  return [...commentInput(await placed(next.comments ?? [], read)), ...next.input];
}

/**
 * The server's events, for the prompt boxes kept here: a deleted or archived
 * thread's goes, and a thread no box shows sends its next queued prompt
 * once its turn has ended, as the box would have.
 */
export function hearForDrafts(batch: readonly RpcMessage[], deps: QueueDeps): void {
  server = deps;
  for (const message of batch) {
    const params = message.params as { threadId?: string; status?: { type?: string } } | undefined;
    const id = params?.threadId;
    if (!id) continue;
    if (message.method === 'thread/deleted' || message.method === 'thread/archived') dropDraft(id);
    // A thread that isn't this connection's any more is still told to
    // every client as it goes idle; its turns aren't.
    else if (message.method === 'thread/status/changed' && params?.status?.type === 'idle') void sendQueued(id, deps);
  }
}

/** What `hearForDrafts` was given last. */
let server: QueueDeps | undefined;

/** Thread `id` has a prompt queued since its last turn may have ended: it goes now if no box shows it and nothing runs. */
export function queuedOffScreen(id: string): void {
  if (server) void sendQueued(id, server);
}

async function sendQueued(id: string, deps: QueueDeps): Promise<void> {
  if (shown.has(id) || sending.has(id) || !draftOf(id).queued.length) return;
  sending.add(id);
  try {
    // Idle says the turn ended, not how: the thread's last turn does.
    const last = (await deps.turns(id)).at(-1);
    // Back on screen meanwhile: its box sends what is queued.
    if (!last || last.status === 'inProgress' || !draftOf(id).queued.length || shown.has(id)) return;
    if (last.status !== 'completed') {
      // Stopped or failed: the queue goes back to the box, as it does on screen.
      editDraft(id, withQueuedBack);
      return;
    }
    const next = draftOf(id).queued[0];
    // A command runs in the thread's own box, once it is on screen again.
    if (next.command) return;
    editDraft(id, (d) => ({ ...d, queued: d.queued.filter((q) => q.id !== next.id), error: null }));
    try {
      await deps.start(id, await queuedInput(next, (path) => deps.read(id, path)));
    } catch (e) {
      // Kept at the front, with why, for when the thread is on screen again.
      editDraft(id, (d) => ({ ...d, queued: [next, ...d.queued], error: (e as Error).message }));
    }
  } catch {
    // The thread couldn't be read: the queue stays, shown when it is back on screen.
  } finally {
    sending.delete(id);
  }
}
