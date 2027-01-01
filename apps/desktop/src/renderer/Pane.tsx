// One open thread, in a pane of its own: its conversation, controls and
// changes, kept from the server's events. Several panes show several
// threads side by side, as Claude Code's split view does; each joins its
// thread on the server when it opens and leaves it when it closes.
import { useEffect, useRef, useState } from 'react';
import type { Thread, UserInput } from '../protocol/types.gen';
import type { Place, Selected } from './App';
import { call, type RpcMessage } from './bridge';
import { type ControlsState, controlsFor, withControls } from './controls';
import { type TurnDiffs, withDiffs } from './diffs';
import { editDraft, type Held, withBack } from './drafts';
import { reason } from './jobs';
import { useReconnects } from './reconnects';
import { forThread, type Pending } from './requests';
import { join } from './joining';
import type { ListedThread } from './threads';
import { ThreadView } from './ThreadView';
import { useSideChat } from './sideChat';
import { fromThread, rewoundText, type TranscriptState, type View, withEvents } from './transcript';

/** A new thread's first prompt: what goes, and what the box had, which gets it back if it can't. */
export interface FirstPrompt {
  input: UserInput[];
  held: Held;
}

/** The first prompts that a pane has sent, or given back: one drawn again leaves them. */
const taken = new WeakSet<FirstPrompt>();

export type Listener = (batch: readonly RpcMessage[]) => void;

interface Props {
  id: string;
  /** The thread, when the server just made it (a fork). */
  initial?: Thread;
  /** A new thread's first prompt, sent once the pane follows the thread. */
  firstPrompt?: FirstPrompt;
  /** An archived thread: read, not opened, until it is unarchived. */
  archived?: boolean;
  /** The item a search result opened the thread at. */
  at?: Place;
  /** Hear the server's events; returns the way to stop. */
  subscribe(listener: Listener): () => void;
  listed?: ListedThread;
  requests: Pending[];
  /** Everything the server waits on the user for: the side chat's requests are among them. */
  pending: readonly Pending[];
  onAnswer(id: number | string, result: unknown): Promise<void>;
  /** Thread `id` isn't followed any more. */
  onLeft(id: string): void;
  view: View;
  onView(view: View): void;
  planShown: boolean;
  detailsShown: boolean;
  onDetails(shown: boolean): void;
  /** Open a thread the server just made (a fork) in this pane. */
  onOpen(thread: Thread): void;
  /** Open a thread there already, by its id, for `/resume <id>`. */
  onResume(id: string, archived: boolean): void;
  /** Close this pane; absent when it's the only one. */
  onClose?(): void;
}

export function Pane({ id, initial, firstPrompt, archived, at, subscribe, listed, requests, pending, onAnswer, onLeft, view, onView, planShown, detailsShown, onDetails, onOpen, onResume, onClose }: Props) {
  // The thread's side chat (Cmd+;), kept while another thread is shown (`sideChat.ts`).
  const side = useSideChat(id);
  const [selected, setSelected] = useState<Selected>({ id });
  const [transcript, setTranscript] = useState<TranscriptState | null>(null);
  const [controls, setControls] = useState<ControlsState | null>(null);
  /** The turns' diffs, as the server sends them while they run. */
  const [diffs, setDiffs] = useState<TurnDiffs>(new Map());
  /** Events from before the thread's snapshot came, kept to apply after it. */
  const early = useRef<RpcMessage[]>([]);

  useEffect(
    () =>
      subscribe((batch) => {
        // Turns were taken out (`thread/revert`, from here or another
        // window): the thread is read again, as Codex's clients do on
        // `thread/reverted`, and says how many went.
        if (batch.some((m) => m.method === 'thread/reverted' && (m.params as { threadId?: string })?.threadId === id)) {
          void call('thread/read', { threadId: id, includeTurns: true }).then(
            (answer) =>
              setTranscript((before) => {
                const after = fromThread(answer.thread);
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

  // Opening joins the thread on the server, and so does each reconnect,
  // since the server drops a connection's threads with it; the snapshot it
  // answers with replaces the transcript, and the requests still waiting
  // come again. Closing the pane leaves it (a turn running in it goes on, as
  // when a window closes).
  const reconnects = useReconnects();
  const first = useRef(true);
  useEffect(
    () => () => {
      void call('thread/unsubscribe', { threadId: id }).catch(() => {});
      onLeft(id);
    },
    [id, onLeft],
  );
  useEffect(() => {
    let open = true;
    // The pane's first state and prompt are for its first opening only.
    const isFirst = first.current;
    first.current = false;
    // The first prompt until it has gone; what stops it gives it back to the box.
    let unsent = firstPrompt && !taken.has(firstPrompt) ? firstPrompt : undefined;
    if (unsent) taken.add(unsent);
    const giveBack = () => {
      const { held } = unsent ?? {};
      unsent = undefined;
      if (held) editDraft(id, (draft) => withBack(draft, [held]));
    };
    const opened = (thread: Thread) => {
      if (!open) return;
      setSelected({ id, thread });
      setControls(controlsFor(id, thread.settings));
      if (!archived) {
        void call('thread/goal/get', { threadId: id }).then((answer) => {
          if (open && answer.goal) setControls((c) => (c ? { ...c, goal: answer.goal ?? null } : c));
        }, () => {});
      }
      // The snapshot, then what came while it was on its way: the server
      // answers at one point in the thread's stream, so nothing repeats.
      setTranscript(withEvents(fromThread(thread), early.current));
      early.current = [];
      // Only now, so the pane sees the turn from its start.
      const prompt = unsent;
      unsent = undefined;
      if (prompt) {
        call('turn/start', { threadId: id, input: prompt.input }).catch((error: Error) => {
          unsent = prompt;
          giveBack();
          if (open) setSelected({ id, thread, error: reason(error) });
        });
      }
    };
    if (archived) {
      // The server doesn't open an archived thread (Codex's rule); it can
      // still be read.
      call('thread/read', { threadId: id, includeTurns: true }).then(
        (answer) => opened(answer.thread),
        (error: Error) => open && setSelected({ id, error: reason(error) }),
      );
      return () => {
        open = false;
      };
    }
    if (initial && isFirst) opened(initial);
    else {
      join(id, () => open).then(opened, (error: Error) => {
        giveBack();
        if (open) setSelected({ id, error: reason(error) });
      });
    }
    return () => {
      open = false;
      giveBack();
    };
    // `initial` and `firstPrompt` are only the thread's first state.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id, reconnects]);

  return (
    <ThreadView
      selected={selected}
      archived={archived}
      at={at}
      listed={listed}
      transcript={transcript}
      view={view}
      onView={onView}
      requests={requests}
      side={side}
      sideRequests={side.id ? forThread(pending, side.id) : []}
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
