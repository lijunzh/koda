// The prompt box: Enter sends (or adds to the running turn, as the TUI
// steers), Shift+Enter starts a new line, Stop or Esc stops the turn. Enter
// while the session is still opening sends once it is open. Text added to a
// turn that was stopped or failed before the model took it comes back here.
// Files go with the prompt as Claude Code's desktop app attaches them: the
// "+" button, a drop, a paste, or `@` (`Attachments.tsx`).
import { type ReactNode, useEffect, useRef, useState } from 'react';
import type { UserInput } from '../protocol/types.gen';
import { AttachButton, AttachmentChips, MentionList, useAttachments } from './Attachments';
import type { FoundFile } from './attach';
import { call } from './bridge';
import { type SentSteer, settle, steerId, withDropped } from './steers';
import { statusLine, type TurnView, workedFor } from './transcript';

interface Props {
  sessionId: string;
  running: TurnView | undefined;
  /** The session's turns: they show what became of text added to one. */
  turns: readonly TurnView[];
  /** Whether the session is open on the server and can take a prompt. */
  ready: boolean;
  /** The session couldn't be opened: nothing typed here can be sent. */
  failed?: boolean;
  /** What the server waits on the user for, if anything: the status line says so. */
  waiting: string | null;
  /** The controls under the box: the model and the mode. */
  foot?: ReactNode;
  /** The box's name, for a second one on screen (the side chat's). */
  label?: string;
  /** What the empty box says while no turn runs. */
  placeholder?: string;
  /** What a new turn's prompt becomes before it goes (the side chat's boundary). */
  prepare?(input: UserInput[]): UserInput[];
  /**
   * A typed command the box's owner handles itself (`/btw`, `/side`): the
   * prompt, before it would be sent; whether it was handled.
   */
  onCommand?(prompt: string): boolean;
}

/** The status line while Koda waits on you, in the TUI's words. */
function waitingLabel(method: string): string {
  switch (method) {
    case 'item/toolCall/requestApproval':
      return 'Waiting for your approval';
    case 'item/tool/requestUserInput':
      return 'Waiting for your answer';
    case 'turn/loopCap/requestDecision':
      return 'Waiting for you to go on or stop';
    default:
      return 'Waiting for you';
  }
}

export function Composer({ sessionId, running, turns, ready, failed, waiting, foot, label, placeholder, prepare, onCommand }: Props) {
  const [text, setText] = useState('');
  const [error, setError] = useState<string | null>(null);
  // Enter came while the session was opening: the prompt goes once it is open.
  const [pending, setPending] = useState(false);
  // Text added to a running turn that the model hasn't taken yet.
  const [steers, setSteers] = useState<SentSteer[]>([]);
  const box = useRef<HTMLTextAreaElement>(null);
  const now = useClock(running !== undefined);
  const attach = useAttachments({ sessionId }, box);
  // Where the cursor goes once the text `@` changed is drawn.
  const [cursorAt, setCursorAt] = useState<number | null>(null);
  useEffect(() => {
    if (cursorAt === null) return;
    box.current?.setSelectionRange(cursorAt, cursorAt);
    setCursorAt(null);
  }, [cursorAt]);

  useEffect(() => box.current?.focus(), [sessionId]);

  const stop = () => {
    if (running) void call('turn/interrupt', { sessionId, turnId: running.id }).catch(() => {});
  };

  const deliver = async (prompt: string) => {
    const input = attach.input(prompt);
    if (!input.length) return;
    setText('');
    setError(null);
    const held = attach.clear();
    try {
      if (running) {
        try {
          const id = steerId(running.id);
          await call('turn/steer', { sessionId, expectedTurnId: running.id, input, clientUserMessageId: id });
          // Kept once the server has it: one it refused starts the next turn below.
          const names = held.attachments.map((a) => a.name).join(', ');
          setSteers((sent) => [...sent, { id, turnId: running.id, text: prompt || names }]);
          return;
        } catch {
          // The turn ended meanwhile: this starts the next one.
        }
      }
      await call('turn/start', { sessionId, input: prepare ? prepare(input) : input });
    } catch (e) {
      setText(prompt);
      attach.restore(held);
      setError((e as Error).message);
    }
  };

  // A turn that was stopped or failed gives back the text it never took.
  useEffect(() => {
    if (!steers.length) return;
    const { waiting, dropped } = settle(steers, turns);
    if (waiting.length !== steers.length) setSteers(waiting);
    if (dropped.length) setText((draft) => withDropped(dropped, draft));
  }, [steers, turns]);

  const send = () => {
    const prompt = text.trim();
    if (!prompt && !attach.any) return;
    if (!attach.any && onCommand?.(prompt)) {
      setText('');
      return;
    }
    if (!ready) {
      // Kept, and sent when the session is open; one that failed to open keeps the text.
      if (!failed) setPending(true);
      return;
    }
    void deliver(prompt);
  };

  // The session is open: what was sent while it opened goes now, once. Editing
  // the text or Esc took `pending` back, so the text is the one Enter was pressed on.
  useEffect(() => {
    if (!pending) return;
    if (failed) setPending(false);
    else if (ready) {
      setPending(false);
      void deliver(text.trim());
    }
    // `deliver` and `text` are this render's: the one in which the session opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pending, ready, failed]);

  // Shown above the box until the model takes them, as Codex's TUI previews
  // pending steers above its composer (`pending_input_preview.rs`).
  const waitingSteers = running ? steers.filter((steer) => steer.turnId === running.id) : [];

  const pickMention = (file: FoundFile) => {
    const next = attach.choose(text, file);
    if (!next) return;
    setText(next.text);
    setCursorAt(next.cursor);
  };

  return (
    <div className={`composer${attach.dragging ? ' dropping' : ''}`} {...attach.dropHandlers}>
      {pending && !running && !failed && (
        <div className="working" data-testid="send-pending">
          <span className="spinner" aria-hidden>
            ✻
          </span>{' '}
          Opening the session… your message is sent when it's open <span className="meta">(Esc to take it back)</span>
        </div>
      )}
      {running && (
        <div className="working" data-testid="working">
          <span className="spinner" aria-hidden>
            ✻
          </span>{' '}
          {waiting ? waitingLabel(waiting) : statusLine(running)}
          {running.startedAt ? <span className="meta"> {workedFor(Math.max(0, now - running.startedAt * 1000))}</span> : null}
        </div>
      )}
      {waitingSteers.length > 0 && (
        <ul className="steers-waiting" data-testid="steers-waiting" aria-label="Koda reads these at its next step">
          {waitingSteers.map((steer) => (
            <li key={steer.id}>{steer.text}</li>
          ))}
        </ul>
      )}
      {error && <p className="problem">{error}</p>}
      <MentionList attach={attach} onPick={pickMention} />
      <AttachmentChips attach={attach} />
      <div className="composer-row">
        <textarea
          ref={box}
          value={text}
          rows={3}
          placeholder={running ? 'Add to what Koda is doing…' : (placeholder ?? 'Ask Koda…')}
          aria-label={label ?? 'Prompt'}
          onPaste={attach.onPaste}
          onChange={(e) => {
            setText(e.target.value);
            attach.typed(e.target.value, e.target.selectionStart);
            // Changed since Enter: it isn't the prompt that was sent any more.
            setPending(false);
          }}
          onClick={(e) => attach.typed(text, e.currentTarget.selectionStart)}
          onBlur={attach.closeSearch}
          onKeyDown={(e) => {
            const listed = attach.listKey(e, text);
            if (listed !== false) {
              e.preventDefault();
              if (listed !== true) {
                setText(listed.text);
                setCursorAt(listed.cursor);
              }
              return;
            }
            // Enter that confirms an input method's candidate doesn't send.
            if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && e.keyCode !== 229) {
              e.preventDefault();
              send();
            } else if (e.key === 'Escape' && pending) {
              e.preventDefault();
              setPending(false);
            } else if (e.key === 'Escape' && running) {
              e.preventDefault();
              stop();
            }
          }}
        />
        {running ? (
          <button className="send stop" aria-label="Stop" title="Stop (Esc)" onClick={stop}>
            ■
          </button>
        ) : (
          <button className="send" aria-label="Send" onClick={send} disabled={!ready || (!text.trim() && !attach.any)}>
            ↑
          </button>
        )}
      </div>
      <div className="composer-foot">
        <div className="foot-left">
          <AttachButton attach={attach} />
        </div>
        {foot && <div className="foot-right">{foot}</div>}
      </div>
    </div>
  );
}

/** The time now, ticking each second while `on`. */
function useClock(on: boolean): number {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    if (!on) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [on]);
  return now;
}
