// A thread's side chat, as Claude Code's desktop app has one: a question
// about the thread that leaves it alone, in a tab of the side panel. The
// main process forks the thread for it (`side-chat.ts`); here it is kept
// from the server's events like any open thread, with Codex's boundary
// ahead of its first question, and deleted when it closes or the thread
// it belongs to does.
//
// It is its thread's, as the side chat's pane is in Claude Code's app: kept
// here by thread, not in the thread's view, so switching to another
// thread and back finds it as it was, a turn that ran meanwhile included,
// and its prompt box keeps what was typed and queued (`drafts.ts`, by the
// fork's id). Its fork stays open on the server while the app runs: this
// window joined it when it made it. It is deleted when its tab closes; when
// its thread is archived or deleted, or the page loads again, the main
// process deletes it (`side-chat.ts`), and it is forgotten here.
import { useCallback, useSyncExternalStore } from 'react';
import { SIDE_BOUNDARY } from '../protocol/side.gen';
import type { UserInput } from '../protocol/types.gen';
import { call, type RpcMessage } from './bridge';
import { promptParts } from './comments';
import { renameDictation } from './dictation';
import { marked } from './dictatedText';
import { draftOf, dropDraft, editDraft, neverStore } from './drafts';
import { join } from './joining';
import { fromThread, type TranscriptState, withEvents } from './transcript';

export interface SideChatState {
  /** The fork the side chat runs in, once the main process has made it. */
  id: string | null;
  transcript: TranscriptState | null;
  /** How many of its turns it inherited from the thread: the side chat shows the rest. */
  inherited: number;
  opening: boolean;
  error: string | null;
}

export interface SideChat extends SideChatState {
  /** Where its prompt box keeps what is typed: the fork's id, or before it exists a place of its own. */
  box: string;
  /** Open it, if it isn't; with a question, ask it. */
  start(question?: string, dictated?: string[]): void;
  /** Close it: the fork is deleted. */
  close(): void;
  /** What a prompt sends: the first goes after Codex's boundary. */
  prepare(input: UserInput[]): UserInput[];
}

const CLOSED: SideChatState = { id: null, transcript: null, inherited: 0, opening: false, error: null };

/** Codex's boundary ahead of `input`'s text, for the side chat's first question. */
export function withBoundary(input: UserInput[]): UserInput[] {
  const at = input.findIndex((part) => part.type === 'text');
  if (at < 0) return [{ type: 'text', text: SIDE_BOUNDARY }, ...input];
  return input.map((part, i) =>
    i === at && part.type === 'text' ? { ...part, text: `${SIDE_BOUNDARY}\n\n${part.text}` } : part,
  );
}

/** One thread's side chat, with what it holds until its snapshot comes. */
interface Held {
  state: SideChatState;
  /** Events for the fork that came before its snapshot. */
  early: RpcMessage[];
  /** Whether the boundary has gone, ahead of the first question. */
  bounded: boolean;
}

const chats = new Map<string, Held>();
const watchers = new Map<string, Set<() => void>>();

/**
 * Where the prompt box keeps what is typed before the fork exists; it moves
 * to the fork's id when the fork comes, so nothing typed meanwhile is lost.
 */
export const openingDraftKey = (threadId: string) => `side-chat-opening:${threadId}`;

/** Thread `threadId`'s side chat: the same object until it changes. */
export function sideChatOf(threadId: string): SideChatState {
  return chats.get(threadId)?.state ?? CLOSED;
}

function held(threadId: string): Held {
  let h = chats.get(threadId);
  if (!h) {
    h = { state: CLOSED, early: [], bounded: false };
    chats.set(threadId, h);
  }
  return h;
}

function setChat(threadId: string, change: (s: SideChatState) => SideChatState) {
  const h = held(threadId);
  const next = change(h.state);
  if (next === h.state) return;
  h.state = next;
  for (const watcher of watchers.get(threadId) ?? []) watcher();
}

/** Forget thread `threadId`'s side chat here, and what its box held. */
function forget(threadId: string) {
  const h = chats.get(threadId);
  if (!h) return;
  if (h.state.id) dropDraft(h.state.id);
  dropDraft(openingDraftKey(threadId));
  setChat(threadId, () => CLOSED);
  chats.delete(threadId);
}

function prepareFor(threadId: string, input: UserInput[]): UserInput[] {
  const h = held(threadId);
  if (h.bounded) return input;
  h.bounded = true;
  return withBoundary(input);
}

/** Open thread `threadId`'s side chat, if it isn't; with a question, ask it. `dictated` is what of it was. */
export function startSideChat(threadId: string, question?: string, dictated: string[] = []): void {
  const ask = (id: string) => {
    if (!question?.trim()) return;
    const input = prepareFor(threadId, marked(promptParts(question.trim()), dictated));
    void call('turn/start', { threadId: id, input }).catch((e: Error) =>
      setChat(threadId, (s) => (s.id === id ? { ...s, error: e.message } : s)),
    );
  };
  const h = held(threadId);
  if (h.state.id) return ask(h.state.id);
  if (h.state.opening) return;
  h.early = [];
  h.bounded = false;
  neverStore(openingDraftKey(threadId));
  setChat(threadId, () => ({ ...CLOSED, opening: true }));
  window.koda.startSideChat({ threadId }).then(
    (answer) => {
      // Closed, or its thread gone, while it opened: the fork goes too.
      if (chats.get(threadId) !== h || !h.state.opening) {
        void window.koda.closeSideChat({ threadId: answer.thread.id }).catch(() => {});
        return;
      }
      const id = answer.thread.id;
      const inherited = fromThread(answer.thread).turns.length;
      const transcript = withEvents(fromThread(answer.thread), h.early);
      h.early = [];
      // What was typed while it opened is the fork's now.
      const typed = draftOf(openingDraftKey(threadId));
      renameDictation(openingDraftKey(threadId), id);
      dropDraft(openingDraftKey(threadId));
      neverStore(id);
      editDraft(id, () => typed);
      setChat(threadId, () => ({ id, transcript, inherited, opening: false, error: null }));
      ask(id);
    },
    // Without Electron's "Error invoking remote method …" in front.
    (e: Error) =>
      setChat(threadId, () => ({ ...CLOSED, error: e.message.replace(/^(Error invoking remote method '[^']+': )?(Error: )?/, '') })),
  );
}

/** Close thread `threadId`'s side chat: its fork is deleted. */
export function closeSideChat(threadId: string): void {
  const id = sideChatOf(threadId).id;
  forget(threadId);
  if (id) void window.koda.closeSideChat({ threadId: id }).catch(() => {});
}

/**
 * The server's events, for the side chats kept here, whether or not a pane
 * shows them; a deleted or archived thread's side chat is forgotten (the
 * main process deletes its fork).
 */
export function hearForSideChats(batch: readonly RpcMessage[]): void {
  for (const message of batch) {
    const id = (message.params as { threadId?: unknown } | undefined)?.threadId;
    if (typeof id === 'string' && (message.method === 'thread/deleted' || message.method === 'thread/archived')) forget(id);
  }
  for (const [threadId, h] of chats) {
    if (h.state.transcript) {
      setChat(threadId, (s) => {
        const transcript = withEvents(s.transcript!, batch);
        return transcript === s.transcript ? s : { ...s, transcript };
      });
    }
    else if (h.state.opening) h.early.push(...batch);
  }
}

/**
 * The server drops a connection's threads with it: after a reconnect each
 * open side chat joins its fork again, and the snapshot it answers with
 * replaces the transcript.
 */
export function rejoinSideChats(): void {
  for (const [threadId, h] of chats) {
    const id = h.state.id;
    if (!id) continue;
    join(id, () => sideChatOf(threadId).id === id).then(
      (thread) => setChat(threadId, (s) => (s.id === id ? { ...s, transcript: fromThread(thread), error: null } : s)),
      (e: Error) => setChat(threadId, (s) => (s.id === id ? { ...s, error: e.message } : s)),
    );
  }
}

/** The side chat of thread `threadId`, kept here (above). */
export function useSideChat(threadId: string): SideChat {
  const state = useSyncExternalStore(
    useCallback(
      (watcher: () => void) => {
        const set = watchers.get(threadId) ?? new Set();
        set.add(watcher);
        watchers.set(threadId, set);
        return () => {
          set.delete(watcher);
          if (!set.size) watchers.delete(threadId);
        };
      },
      [threadId],
    ),
    () => sideChatOf(threadId),
  );
  const start = useCallback((question?: string, dictated?: string[]) => startSideChat(threadId, question, dictated), [threadId]);
  const close = useCallback(() => closeSideChat(threadId), [threadId]);
  const prepare = useCallback((input: UserInput[]) => prepareFor(threadId, input), [threadId]);
  return { ...state, box: state.id ?? openingDraftKey(threadId), start, close, prepare };
}
