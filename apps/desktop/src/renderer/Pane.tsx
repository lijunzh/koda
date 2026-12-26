// One open session, in a pane of its own: its conversation, controls and
// changes, kept from the server's events. Several panes show several
// sessions side by side, as Claude Code's split view does; each joins its
// session on the server when it opens and leaves it when it closes.
import { useEffect, useRef, useState } from 'react';
import type { Session, UserInput } from '../protocol/types.gen';
import type { Place, Selected } from './App';
import { call, type RpcMessage } from './bridge';
import { type ControlsState, controlsFor, withControls } from './controls';
import { type TurnDiffs, withDiffs } from './diffs';
import { useReconnects } from './reconnects';
import { forSession, type Pending } from './requests';
import type { ListedSession } from './sessions';
import { SessionView } from './SessionView';
import { useSideChat } from './sideChat';
import { fromSession, rewoundText, type TranscriptState, type View, withEvents } from './transcript';

export type Listener = (batch: readonly RpcMessage[]) => void;

interface Props {
  id: string;
  /** The session, when the server just made it (a fork). */
  initial?: Session;
  /** A new session's first prompt, sent once the pane follows the session. */
  firstPrompt?: UserInput[];
  /** An archived session: read, not opened, until it is unarchived. */
  archived?: boolean;
  /** The item a search result opened the session at. */
  at?: Place;
  /** Hear the server's events; returns the way to stop. */
  subscribe(listener: Listener): () => void;
  listed?: ListedSession;
  requests: Pending[];
  /** Everything the server waits on the user for: the side chat's requests are among them. */
  pending: readonly Pending[];
  onAnswer(id: number | string, result: unknown): Promise<void>;
  view: View;
  onView(view: View): void;
  planShown: boolean;
  detailsShown: boolean;
  onDetails(shown: boolean): void;
  /** Open a session the server just made (a fork) in this pane. */
  onOpen(session: Session): void;
  /** Open a session there already, by its id, for `/resume <id>`. */
  onResume(id: string, archived: boolean): void;
  /** Close this pane; absent when it's the only one. */
  onClose?(): void;
}

export function Pane({ id, initial, firstPrompt, archived, at, subscribe, listed, requests, pending, onAnswer, view, onView, planShown, detailsShown, onDetails, onOpen, onResume, onClose }: Props) {
  // The session's side chat (Cmd+;), kept while another session is shown (`sideChat.ts`).
  const side = useSideChat(id);
  const [selected, setSelected] = useState<Selected>({ id });
  const [transcript, setTranscript] = useState<TranscriptState | null>(null);
  const [controls, setControls] = useState<ControlsState | null>(null);
  /** The turns' diffs, as the server sends them while they run. */
  const [diffs, setDiffs] = useState<TurnDiffs>(new Map());
  /** Events from before the session's snapshot came, kept to apply after it. */
  const early = useRef<RpcMessage[]>([]);

  useEffect(
    () =>
      subscribe((batch) => {
        // Turns were taken out (`session/revert`, from here or another
        // window): the session is read again, as Codex's clients do on
        // `thread/reverted`, and says how many went.
        if (batch.some((m) => m.method === 'session/reverted' && (m.params as { sessionId?: string })?.sessionId === id)) {
          void call('session/read', { sessionId: id, includeTurns: true }).then(
            (answer) =>
              setTranscript((before) => {
                const after = fromSession(answer.session);
                const gone = (before?.turns.length ?? 0) - after.turns.length;
                const text = gone > 0 ? rewoundText(gone) : 'Turns were taken out of the conversation. Files they changed are as they were.';
                return { ...after, notices: [{ key: `rewound-${Date.now()}`, tone: 'ok', text, afterItems: 0, afterTurns: after.turns.length }] };
              }),
            () => {},
          );
        }
        setControls((state) => (state ? withControls(state, batch) : state));
        setDiffs((state) => withDiffs(state, id, batch));
        setTranscript((state) => {
          if (state) return withEvents(state, batch);
          // The snapshot hasn't come yet: keep the events for it.
          early.current.push(...batch);
          return state;
        });
      }),
    [id, subscribe],
  );

  // Opening joins the session on the server, and so does each reconnect,
  // since the server drops a connection's sessions with it; the snapshot it
  // answers with replaces the transcript, and the requests still waiting
  // come again. Closing the pane leaves it (a turn running in it goes on, as
  // when a window closes).
  const reconnects = useReconnects();
  const first = useRef(true);
  useEffect(
    () => () => {
      void call('session/unsubscribe', { sessionId: id }).catch(() => {});
    },
    [id],
  );
  useEffect(() => {
    let open = true;
    // The pane's first state and prompt are for its first opening only.
    const isFirst = first.current;
    first.current = false;
    const opened = (session: Session) => {
      if (!open) return;
      setSelected({ id, session });
      setControls(controlsFor(id, session.settings));
      if (!archived) {
        void call('session/goal/get', { sessionId: id }).then((answer) => {
          if (open && answer.goal) setControls((c) => (c ? { ...c, goal: answer.goal ?? null } : c));
        }, () => {});
      }
      // The snapshot, then what came while it was on its way: the server
      // answers at one point in the session's stream, so nothing repeats.
      setTranscript(withEvents(fromSession(session), early.current));
      early.current = [];
      // Only now, so the pane sees the turn from its start.
      if (firstPrompt && isFirst) {
        call('turn/start', { sessionId: id, input: firstPrompt }).catch(
          (error: Error) => open && setSelected({ id, session, error: error.message }),
        );
      }
    };
    if (archived) {
      // The server doesn't open an archived session (Codex's rule); it can
      // still be read.
      call('session/read', { sessionId: id, includeTurns: true }).then(
        (answer) => opened(answer.session),
        (error: Error) => open && setSelected({ id, error: error.message }),
      );
      return () => {
        open = false;
      };
    }
    if (initial && isFirst) opened(initial);
    else {
      call('session/resume', { sessionId: id }).then(
        (answer) => opened(answer.session),
        (error: Error) => open && setSelected({ id, error: error.message }),
      );
    }
    return () => {
      open = false;
    };
    // `initial` and `firstPrompt` are only the session's first state.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id, reconnects]);

  return (
    <SessionView
      selected={selected}
      archived={archived}
      at={at}
      listed={listed}
      transcript={transcript}
      view={view}
      onView={onView}
      requests={requests}
      side={side}
      sideRequests={side.id ? forSession(pending, side.id) : []}
      controls={controls}
      diffs={diffs}
      planShown={planShown}
      detailsShown={detailsShown}
      onDetails={onDetails}
      onOpen={onOpen}
      onResume={onResume}
      onAnswer={onAnswer}
      onClose={onClose}
    />
  );
}
