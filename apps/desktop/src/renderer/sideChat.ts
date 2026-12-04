// A session's side chat, as Claude Code's desktop app has one: a question
// about the session that leaves it alone, in a tab of the side panel. The
// main process forks the session for it (`side-chat.ts`); here it is kept
// from the server's events like any open session, with Codex's boundary
// ahead of its first question, and deleted when it closes or the session
// it belongs to does.
import { useCallback, useEffect, useRef, useState } from 'react';
import { SIDE_BOUNDARY } from '../protocol/side.gen';
import type { UserInput } from '../protocol/types.gen';
import { call, type RpcMessage } from './bridge';
import type { Listener } from './Pane';
import { useReconnects } from './reconnects';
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

/** The side chat of session `sessionId`, kept from the events `subscribe` gives. */
export function useSideChat(sessionId: string, subscribe: (listener: Listener) => () => void): SideChat {
  const [state, setState] = useState<SideChatState>(CLOSED);
  // What the latest render has, for the callbacks below.
  const now = useRef(state);
  now.current = state;
  // Events for the fork that came before its snapshot.
  const early = useRef<RpcMessage[]>([]);
  // Whether the boundary has gone, ahead of the first question.
  const bounded = useRef(false);

  useEffect(
    () =>
      subscribe((batch) =>
        setState((s) => {
          if (s.transcript) return { ...s, transcript: withEvents(s.transcript, batch) };
          if (s.opening) early.current.push(...batch);
          return s;
        }),
      ),
    [subscribe],
  );

  // The server drops a connection's sessions with it: after a reconnect an
  // open side chat joins its fork again, and the snapshot it answers with
  // replaces the transcript.
  const reconnects = useReconnects();
  useEffect(() => {
    const id = now.current.id;
    if (reconnects === 0 || !id) return;
    call('session/resume', { sessionId: id }).then(
      (answer) =>
        setState((s) => (s.id === id ? { ...s, transcript: fromSession(answer.session), error: null } : s)),
      (e: Error) => setState((s) => (s.id === id ? { ...s, error: e.message } : s)),
    );
  }, [reconnects]);

  const prepare = useCallback((input: UserInput[]) => {
    if (bounded.current) return input;
    bounded.current = true;
    return withBoundary(input);
  }, []);

  const start = useCallback(
    (question?: string) => {
      const ask = (id: string) => {
        if (!question?.trim()) return;
        const input = prepare([{ type: 'text', text: question.trim() }]);
        void call('turn/start', { sessionId: id, input }).catch((e: Error) =>
          setState((s) => (s.id === id ? { ...s, error: e.message } : s)),
        );
      };
      const open = now.current;
      if (open.id) return ask(open.id);
      if (open.opening) return;
      early.current = [];
      bounded.current = false;
      setState({ ...CLOSED, opening: true });
      window.koda.startSideChat({ sessionId }).then(
        (answer) => {
          const inherited = fromSession(answer.session).turns.length;
          const transcript = withEvents(fromSession(answer.session), early.current);
          early.current = [];
          setState({ id: answer.session.id, transcript, inherited, opening: false, error: null });
          ask(answer.session.id);
        },
        // Without Electron's "Error invoking remote method …" in front.
        (e: Error) =>
          setState({ ...CLOSED, error: e.message.replace(/^(Error invoking remote method '[^']+': )?(Error: )?/, '') }),
      );
    },
    [sessionId, prepare],
  );

  const close = useCallback(() => {
    const id = now.current.id;
    setState(CLOSED);
    if (id) void window.koda.closeSideChat({ sessionId: id }).catch(() => {});
  }, []);

  // Another session in the pane, or the pane closing: this one's side chat goes.
  useEffect(() => close, [sessionId, close]);

  return { ...state, start, close, prepare };
}
