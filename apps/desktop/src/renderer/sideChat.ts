// A session's side chat, as Claude Code's desktop app has one: a question
// about the session that leaves it alone, in a tab of the side panel. The
// main process forks the session for it (`side-chat.ts`); here it is kept
// from the server's events like any open session, with Codex's boundary
// ahead of its first question, and deleted when it closes or the session
// it belongs to does.
//
// It is its session's, as the side chat's pane is in Claude Code's app: kept
// here by session, not in the session's view, so switching to another
// session and back finds it as it was, a turn that ran meanwhile included,
// and its prompt box keeps what was typed and queued (`drafts.ts`, by the
// fork's id). Its fork stays open on the server while the app runs: this
// window joined it when it made it. It is deleted when its tab closes; when
// its session is archived or deleted, or the page loads again, the main
// process deletes it (`side-chat.ts`), and it is forgotten here.
import { useCallback, useSyncExternalStore } from 'react';
import { SIDE_BOUNDARY } from '../protocol/side.gen';
import type { UserInput } from '../protocol/types.gen';
import { call, type RpcMessage } from './bridge';
import { promptParts } from './comments';
import { draftOf, dropDraft, editDraft } from './drafts';
import { fromSession, type TranscriptState, withEvents } from './transcript';

export interface SideChatState {
  /** The fork the side chat runs in, once the main process has made it. */
  id: string | null;
  transcript: TranscriptState | null;
  /** How many of its turns it inherited from the session: the side chat shows the rest. */
  inherited: number;
  opening: boolean;
  error: string | null;
}

export interface SideChat extends SideChatState {
  /** Where its prompt box keeps what is typed: the fork's id, or before it exists a place of its own. */
  box: string;
  /** Open it, if it isn't; with a question, ask it. */
  start(question?: string): void;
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

/** One session's side chat, with what it holds until its snapshot comes. */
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
export const openingDraftKey = (sessionId: string) => `side-chat-opening:${sessionId}`;

/** Session `sessionId`'s side chat: the same object until it changes. */
export function sideChatOf(sessionId: string): SideChatState {
  return chats.get(sessionId)?.state ?? CLOSED;
}

function held(sessionId: string): Held {
  let h = chats.get(sessionId);
  if (!h) {
    h = { state: CLOSED, early: [], bounded: false };
    chats.set(sessionId, h);
  }
  return h;
}

function setChat(sessionId: string, change: (s: SideChatState) => SideChatState) {
  const h = held(sessionId);
  const next = change(h.state);
  if (next === h.state) return;
  h.state = next;
  for (const watcher of watchers.get(sessionId) ?? []) watcher();
}

/** Forget session `sessionId`'s side chat here, and what its box held. */
function forget(sessionId: string) {
  const h = chats.get(sessionId);
  if (!h) return;
  if (h.state.id) dropDraft(h.state.id);
  dropDraft(openingDraftKey(sessionId));
  setChat(sessionId, () => CLOSED);
  chats.delete(sessionId);
}

function prepareFor(sessionId: string, input: UserInput[]): UserInput[] {
  const h = held(sessionId);
  if (h.bounded) return input;
  h.bounded = true;
  return withBoundary(input);
}

/** Open session `sessionId`'s side chat, if it isn't; with a question, ask it. */
export function startSideChat(sessionId: string, question?: string): void {
  const ask = (id: string) => {
    if (!question?.trim()) return;
    const input = prepareFor(sessionId, promptParts(question.trim()));
    void call('turn/start', { sessionId: id, input }).catch((e: Error) =>
      setChat(sessionId, (s) => (s.id === id ? { ...s, error: e.message } : s)),
    );
  };
  const h = held(sessionId);
  if (h.state.id) return ask(h.state.id);
  if (h.state.opening) return;
  h.early = [];
  h.bounded = false;
  setChat(sessionId, () => ({ ...CLOSED, opening: true }));
  window.koda.startSideChat({ sessionId }).then(
    (answer) => {
      // Closed, or its session gone, while it opened: the fork goes too.
      if (chats.get(sessionId) !== h || !h.state.opening) {
        void window.koda.closeSideChat({ sessionId: answer.session.id }).catch(() => {});
        return;
      }
      const id = answer.session.id;
      const inherited = fromSession(answer.session).turns.length;
      const transcript = withEvents(fromSession(answer.session), h.early);
      h.early = [];
      // What was typed while it opened is the fork's now.
      const typed = draftOf(openingDraftKey(sessionId));
      dropDraft(openingDraftKey(sessionId));
      editDraft(id, () => typed);
      setChat(sessionId, () => ({ id, transcript, inherited, opening: false, error: null }));
      ask(id);
    },
    // Without Electron's "Error invoking remote method …" in front.
    (e: Error) =>
      setChat(sessionId, () => ({ ...CLOSED, error: e.message.replace(/^(Error invoking remote method '[^']+': )?(Error: )?/, '') })),
  );
}

/** Close session `sessionId`'s side chat: its fork is deleted. */
export function closeSideChat(sessionId: string): void {
  const id = sideChatOf(sessionId).id;
  forget(sessionId);
  if (id) void window.koda.closeSideChat({ sessionId: id }).catch(() => {});
}

/**
 * The server's events, for the side chats kept here, whether or not a pane
 * shows them; a deleted or archived session's side chat is forgotten (the
 * main process deletes its fork).
 */
export function hearForSideChats(batch: readonly RpcMessage[]): void {
  for (const message of batch) {
    const id = (message.params as { sessionId?: unknown } | undefined)?.sessionId;
    if (typeof id === 'string' && (message.method === 'session/deleted' || message.method === 'session/archived')) forget(id);
  }
  for (const [sessionId, h] of chats) {
    if (h.state.transcript) {
      setChat(sessionId, (s) => {
        const transcript = withEvents(s.transcript!, batch);
        return transcript === s.transcript ? s : { ...s, transcript };
      });
    }
    else if (h.state.opening) h.early.push(...batch);
  }
}

/**
 * The server drops a connection's sessions with it: after a reconnect each
 * open side chat joins its fork again, and the snapshot it answers with
 * replaces the transcript.
 */
export function rejoinSideChats(): void {
  for (const [sessionId, h] of chats) {
    const id = h.state.id;
    if (!id) continue;
    call('session/resume', { sessionId: id }).then(
      (answer) => setChat(sessionId, (s) => (s.id === id ? { ...s, transcript: fromSession(answer.session), error: null } : s)),
      (e: Error) => setChat(sessionId, (s) => (s.id === id ? { ...s, error: e.message } : s)),
    );
  }
}

/** The side chat of session `sessionId`, kept here (above). */
export function useSideChat(sessionId: string): SideChat {
  const state = useSyncExternalStore(
    useCallback(
      (watcher: () => void) => {
        const set = watchers.get(sessionId) ?? new Set();
        set.add(watcher);
        watchers.set(sessionId, set);
        return () => {
          set.delete(watcher);
          if (!set.size) watchers.delete(sessionId);
        };
      },
      [sessionId],
    ),
    () => sideChatOf(sessionId),
  );
  const start = useCallback((question?: string) => startSideChat(sessionId, question), [sessionId]);
  const close = useCallback(() => closeSideChat(sessionId), [sessionId]);
  const prepare = useCallback((input: UserInput[]) => prepareFor(sessionId, input), [sessionId]);
  return { ...state, box: state.id ?? openingDraftKey(sessionId), start, close, prepare };
}
