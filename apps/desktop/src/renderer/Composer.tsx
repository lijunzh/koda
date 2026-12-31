// The prompt box: Enter sends (or adds to the running turn, as the TUI
// steers), Shift+Enter starts a new line, Stop or Esc stops the turn. Enter
// while the thread is still opening sends once it is open. A message added
// to a turn that was stopped or failed before the model took it comes back
// here, with what was attached to it.
// Files go with the prompt as Claude Code's desktop app attaches them: the
// "+" button, a drop, a paste, or `@` (`Attachments.tsx`). `/` and `$` open
// Claude's menu of skills and commands (`CommandMenu.tsx`), and a command
// typed at the start runs in the app. What is typed, attached and queued is
// the thread's, kept while another thread is on screen (`drafts.ts`), and
// so are the comments on replies and files that go with the next prompt.
import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { UserInput } from '../protocol/types.gen';
import { AttachButton, AttachmentChips, MentionList, useAttachments } from './Attachments';
import type { FoundFile } from './attach';
import { call } from './bridge';
import { CommandList, usePromptMenu } from './CommandMenu';
import type { DictationAbout } from '../main/dictation';
import { marked } from './dictatedText';
import { type Dictated, draftBox } from './dictation';
import { DictationHint, ListeningRow, usePromptDictation } from './PromptDictation';
import { usePromptHistory } from './HistoryRecall';
import { ReturnIcon } from './Icons';
import { CommentChips } from './CommentLayer';
import { type Comment, commentInput, placed, unseen } from './comments';
import { fileText } from './FilesPane';
import { type Command, commandOf, type MenuItem, notHere, skillParts, takesNothing, waitsForTurn } from './commands';
import { fieldSetter, carriedOver, type Draft, draftOf, type Held, heldLabel, onSendComments, queuedId, queuedInput, queuedOffScreen, showDraft, takeComments, useDraft, withBack, withQueuedBack } from './drafts';
import { windowOpen } from './useDialog';
import { settle, steerId, takesNone } from './steers';
import { stopTurn } from './stop';
import { commandStartedAt, statusLine, type TurnView, workedFor } from './transcript';

interface Props {
  threadId: string;
  running: TurnView | undefined;
  /** The thread's turns: they show what became of text added to one. */
  turns: readonly TurnView[];
  /** Whether the thread is open on the server and can take a prompt. */
  ready: boolean;
  /** The thread couldn't be opened: nothing typed here can be sent. */
  failed?: boolean;
  /** What the server waits on the user for, if anything: the status line says so. */
  waiting: string | null;
  /** Whether that is a message to another thread, to send or not. */
  messageWaits?: boolean;
  /** What it waits for is asked before a call runs, not by one that runs. */
  beforeCall: boolean;
  /** A card above that nothing waits for, and that takes Esc first. */
  cardAbove?: boolean;
  /** The controls under the box: the model and the mode. */
  foot?: ReactNode;
  /** Under the box at the left: the folder. */
  footLeft?: ReactNode;
  /** The box's name, for a second one on screen (the side chat's). */
  label?: string;
  /** What the empty box says while no turn runs. */
  placeholder?: string;
  /** What a new turn's prompt becomes before it goes (the side chat's boundary). */
  prepare?(input: UserInput[]): UserInput[];
  /** The thread's folder, whose skills `/` and `$` offer. */
  folder?: string | null;
  /** What is likely to be dictated about. */
  about?: DictationAbout;
  /** The commands `/` offers, run by `onCommand`; none, none offered. */
  commands?: readonly Command[];
  /**
   * Run a command typed at the start of the prompt, with what followed its
   * name; returns why it couldn't, or null.
   */
  onCommand?(command: Command, args: string): string | null;
  /**
   * Run a command queued during a turn, with the comments it was queued with;
   * rejects with why it couldn't start one of its own.
   */
  onQueuedCommand?(command: Command, args: string, comments: Comment[], dictated: string[]): Promise<void>;
  /** Text to put back in the box when it is empty, as a rewound turn's prompt; `at` tells two apart. */
  refill?: { text: string; dictated: string[]; at: number } | null;
  /** The box has text in it, however it came there. */
  onText?(): void;
  /**
   * The suggested next prompt, as Claude Code's: gray text in the empty
   * box, which Tab or → puts in it to edit or send.
   */
  suggestion?: string | null;
  /** Show Files, which opens the file of the comment being edited. */
  onCommentedFile?(): void;
}

/** How soon a second Esc must follow the first to open the rewind list, as the TUI's. */
const DOUBLE_ESC_MS = 1500;

const NO_COMMANDS: readonly Command[] = [];

/** What a prompt box does with dictated words. */
interface TakesDictated {
  send(dictated: Dictated): void;
  queue(dictated: Dictated): void;
}
/** The boxes on screen whose thread is open, by thread: one left and come back to is another by the time the last words come. */
const boxes = new Map<string, TakesDictated>();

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

export function Composer({
  threadId,
  running,
  turns,
  ready,
  failed,
  waiting,
  messageWaits,
  beforeCall,
  cardAbove = false,
  foot,
  footLeft,
  label,
  placeholder,
  prepare,
  folder,
  about,
  commands = NO_COMMANDS,
  onCommand,
  onQueuedCommand,
  refill,
  onText,
  suggestion,
  onCommentedFile,
}: Props) {
  // What is typed and queued is the thread's, kept while it is off screen
  // (`drafts.ts`); the side chat's under its fork's id (`sideChat.ts`).
  const key = threadId;
  const [draft, edit] = useDraft(key);
  // Once the thread is open here, this box sends its queue as it sees the
  // turn end; until then (and once it is gone) `drafts.ts` does, so a turn
  // that ends as the thread comes back on screen isn't missed by both.
  useEffect(() => (ready ? showDraft(key) : undefined), [key, ready]);
  const text = draft.text;
  const setText = fieldSetter(edit, 'text');
  // A rewound turn's prompt comes back to an empty box, to edit or send again.
  useEffect(() => {
    if (refill) edit((d) => (d.text.trim() ? d : { ...d, text: refill.text, dictated: refill.dictated }));
  }, [refill]);
  useEffect(() => {
    if (text.trim()) onText?.();
  }, [text, onText]);
  const error = draft.error;
  const setError = fieldSetter(edit, 'error');
  // Enter came while the thread was opening: the prompt goes once it is open.
  // Its words count as typed only if they were seen (`deliver`).
  const [pending, setPending] = useState<{ seen: boolean } | null>(null);
  // Messages added to a running turn that the model hasn't taken yet.
  const steers = draft.steers;
  const setSteers = fieldSetter(edit, 'steers');
  // Prompts queued with ⌘↩ while a turn runs, as Claude Code's desktop app
  // queues them and Codex's Tab does: each goes out as its own turn once the
  // one before completes; a turn stopped or failed gives them all back. One
  // whose turn ends while the thread is off screen goes from `drafts.ts`.
  const queued = draft.queued;
  // Whether a comment waits, or one being written says something.
  const commented = draft.comments.length > 0 || Boolean(draft.commenting?.note.trim());
  const setQueued = fieldSetter(edit, 'queued');
  const box = useRef<HTMLTextAreaElement>(null);
  // `/rewind`, which Esc twice runs, where the box offers it.
  const rewind = commands.find((command) => command.name === 'rewind');
  // When Esc was pressed on the empty box, for a second to open the rewind list.
  const escAt = useRef<number | null>(null);
  const now = useClock(running !== undefined);
  // A command that needed an approval has the start of its call: its time counts from the answer.
  const answeredAt = useRef(0);
  useEffect(() => {
    if (beforeCall) answeredAt.current = Date.now();
  }, [beforeCall, now]);
  const commandStarted = running && !waiting ? commandStartedAt(running) : null;
  const attach = useAttachments({ threadId }, box, {
    attachments: draft.attachments,
    mentions: draft.mentions,
    setAttachments: fieldSetter(edit, 'attachments'),
    setMentions: fieldSetter(edit, 'mentions'),
  });
  const menu = usePromptMenu(folder, commands, box);
  const dictate = usePromptDictation(draftBox(key, about), box, true);
  const dictating = dictate.listening !== null;
  useEffect(() => {
    if (!dictating) return;
    // As typing does: it isn't the prompt that was sent any more, and the rewind list goes.
    setPending(null);
    onText?.();
  }, [dictating]);
  // One line, as Claude Code's prompt box, growing with the text to a cap.
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.min(el.scrollHeight, 240)}px`;
  }, [text, dictating]);
  // What was typed before, shared with the TUI: ↑/↓ and Ctrl+R, as Claude Code's prompt box.
  const recallHistory = usePromptHistory((typed: string) => {
    setText(typed);
    setCursorAt(typed.length);
  }, box);
  // Where the cursor goes once the text `@` changed is drawn.
  const [cursorAt, setCursorAt] = useState<number | null>(null);
  useEffect(() => {
    if (cursorAt === null) return;
    box.current?.setSelectionRange(cursorAt, cursorAt);
    setCursorAt(null);
  }, [cursorAt]);

  useEffect(() => {
    // An open window keeps the keys.
    if (!windowOpen()) box.current?.focus();
    // Typing goes on where it was.
    if (carriedOver.delete(threadId)) box.current?.setSelectionRange(text.length, text.length);
  }, [threadId]);

  const stop = () => {
    if (running) void stopTurn(call, threadId, running.id).catch(() => {});
  };

  const readFile = (path: string) => fileText(threadId, path);
  const lastRead = useRef<Promise<unknown>>(Promise.resolve());

  // The turn running as last drawn, for a message whose answer comes later.
  const runningNow = useRef(running?.id);
  runningNow.current = running?.id;

  /**
   * Send or queue the prompt with its comments. Sending comments alone leaves
   * the box as it is. `typed` is false for dictated words that nobody saw as
   * they are, which don't count as the user's own (`unseen`).
   */
  const deliver = async (prompt: string, mode: 'send' | 'comments' | 'queue' = 'send', typed = true) => {
    const alone = mode === 'comments';
    const { dictated } = draftOf(key);
    const parts = alone ? [] : typed ? [...attach.input(prompt), ...skillParts(prompt, menu.skills)] : unseen(attach.input(prompt));
    const own = marked(parts, dictated);
    const comments = takeComments(key);
    if (!comments.length && !own.length) return;
    if (!alone) setText('');
    setError(null);
    const held: Held = { text: prompt, comments, dictated: alone ? [] : dictated, ...(alone ? {} : attach.clear()) };
    const enqueue = () => setQueued((now) => [...now, { ...held, id: queuedId(), input: own }]);
    if (mode === 'queue') return enqueue();
    try {
      // After the message before it, whose files may still be being read.
      const reading = lastRead.current.then(() => placed(comments, readFile));
      lastRead.current = reading;
      const input = [...commentInput(await reading), ...own];
      if (running) {
        try {
          const id = steerId(running.id);
          await call('turn/steer', { threadId, expectedTurnId: running.id, input, clientUserMessageId: id });
          // Kept once the server has it: one it refused starts the next turn below.
          setSteers((sent) => [...sent, { ...held, id, turnId: running.id }]);
          return;
        } catch (e) {
          // A compaction or a review: it goes after, as Codex's TUI holds one.
          // One that has ended by now sends no queue any more.
          if (takesNone(e) && runningNow.current === running.id) return enqueue();
          // The turn ended meanwhile: this starts the next one.
        }
      }
      await call('turn/start', { threadId, input: prepare ? prepare(input) : input });
    } catch (e) {
      // In front of what was typed since.
      edit((d) => withBack(d, [held]));
      setError((e as Error).message);
    }
  };

  /** ⌘↩: hold what is typed for after the running turn. */
  const queue = (whole = text, seen = true): void => {
    const prompt = whole.trim();
    const typed = attach.any ? null : commandOf(prompt, commands);
    if (typed && !seen) return;
    // It stops the turn, which ⌘↩ is there not to do, and takes the queue with it.
    if (typed?.command.name === 'archive' && !typed.args) return setError('/archive stops the turn and can\'t be queued. Press Enter to archive now.');
    // A command that runs at any time does so now, and one that can't run says why.
    if (typed && (!waitsForTurn(typed) || (typed.args && takesNothing(typed.command)))) return send(whole, seen);
    if (prompt) recallHistory.remember(prompt, threadId);
    if (!typed) return void deliver(prompt, 'queue', seen);
    // Comments go with a prompt, which only `/plan` has.
    const comments = typed.command.name === 'plan' ? takeComments(key) : [];
    const { dictated } = draftOf(key);
    setQueued((now) => [...now, { id: queuedId(), text: prompt, input: [], command: true, comments, dictated }]);
    setText('');
    setError(null);
  };

  // What was sent from the queue starts a turn, which hasn't ended yet.
  const starting = useRef(false);
  /** Send the next of the queue, or run it if it is a command. Its turn's end sends the one after. */
  const sendNext = () => {
    const [next, ...rest] = draftOf(key).queued;
    if (!next || starting.current) return;
    starting.current = true;
    const typed = next.command ? commandOf(next.text, commands) : null;
    if (typed) {
      setQueued(rest);
      void onQueuedCommand?.(typed.command, typed.args, next.comments ?? [], next.dictated ?? []).catch((e: Error) => {
        starting.current = false;
        setError(e.message);
        // Another turn came first, a goal's say: it goes after that one.
        if (e.message.includes('already running')) return setQueued((now) => [next, ...now]);
        // Refused: back in the box, and the rest goes on without it, as in Codex.
        edit((d) => withBack(d, [next]));
        sendNext();
      });
      return;
    }
    setQueued(rest);
    const start = async () => {
      const input = await queuedInput(next, readFile);
      await call('turn/start', { threadId, input: prepare ? prepare(input) : input });
    };
    void start().catch((e: Error) => {
      starting.current = false;
      setQueued((now) => [next, ...now]);
      setError(e.message);
    });
  };

  // A turn that ends sends the next queued prompt if it completed, and gives
  // them all back to the box if it was stopped or failed, as the TUI does. By
  // the turns that have ended: a short one can come and go in one update.
  const over = useRef<Set<string> | null>(null);
  useEffect(() => {
    if (!ready) return;
    const before = over.current;
    over.current = new Set(turns.filter((t) => t.status !== 'inProgress').map((t) => t.id));
    const last = turns.at(-1);
    // Not over yet as the transcript has it: wait for its status.
    if (running || last?.status === 'inProgress') return;
    // As the thread opens here, what is queued was left for this box: a
    // command, or a message whose turn ended as the thread came back.
    if (!last || before?.has(last.id)) return;
    starting.current = false;
    if (!queued.length) return;
    if (last.status === 'completed') sendNext();
    else edit(withQueuedBack);
    // Only the turn's end decides: `queued` is read as it stands then.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [running?.id, turns, ready]);

  // A turn that was stopped or failed gives back the messages it never took.
  useEffect(() => {
    if (!steers.length) return;
    const { waiting, dropped } = settle(steers, turns);
    if (waiting.length !== steers.length) setSteers(waiting);
    edit((d) => withBack(d, dropped));
  }, [steers, turns]);

  const send = (whole = text, seen = true): void => {
    const prompt = whole.trim();
    if (!prompt && !attach.any && !commented) return;
    const typed = attach.any ? null : commandOf(prompt, commands);
    // A command nobody saw as it is stays in the box, for an Enter of its own.
    if (typed && !seen) return;
    // One that starts a turn of its own waits for this one's end, as in Codex
    // and Claude Code.
    if (typed && running && waitsForTurn(typed) && !(typed.args && takesNothing(typed.command))) return queue(whole, seen);
    if (prompt) recallHistory.remember(prompt, threadId);
    if (typed?.args && takesNothing(typed.command)) return setError(`/${typed.command.name} takes no arguments.`);
    if (typed && (typed.command.name === 'help' || typed.command.name === 'skills')) {
      // The menu itself: every command, or every skill.
      // `/skills query` opens the list already searched for it.
      const sign = typed.command.name === 'help' ? '/' : '$';
      const query = typed.command.name === 'skills' ? typed.args.replace(/\s+/g, '-') : '';
      setText(sign + query);
      setCursorAt(1 + query.length);
      menu.show(sign, typed.command.name === 'help' ? 'commands' : 'skills');
      setError(null);
      return;
    }
    if (typed) {
      const problem = notHere(typed.command) ?? onCommand?.(typed.command, typed.args) ?? null;
      setError(problem);
      if (!problem) setText('');
      return;
    }
    if (!ready) {
      // Kept, and sent when the thread is open; one that failed to open keeps the text.
      if (!failed) setPending({ seen });
      return;
    }
    void deliver(prompt, 'send', seen);
  };

  // What dictated words do once they are here: by then the turn may have ended, or another begun.
  const latest = useRef({ send, queue });
  latest.current = { send, queue };
  const mine = useRef<TakesDictated>({
    send: ({ text: whole, shown }) => latest.current.send(whole, shown),
    queue: ({ text: whole, shown }) => latest.current[runningNow.current ? 'queue' : 'send'](whole, shown),
  });
  useEffect(() => {
    // While its thread opens, it can't tell whether a turn runs: the one before it still can.
    if (!ready) return;
    const me = mine.current;
    boxes.set(key, me);
    return () => {
      if (boxes.get(key) === me) boxes.delete(key);
    };
  }, [key, ready]);
  const sendDictated = (dictated: Dictated) => (boxes.get(key) ?? mine.current).send(dictated);
  const queueDictated = (dictated: Dictated) => {
    (boxes.get(key) ?? mine.current).queue(dictated);
    // Off the screen by now, nothing here sees its turn end.
    queuedOffScreen(key);
  };

  // ⌘↩ in a comment's box sends the comments with what is typed here; a
  // command typed here stays, for its own Enter.
  const sendWithComments = useRef(send);
  sendWithComments.current = () => {
    if (attach.any || !commandOf(text.trim(), commands)) send();
    else if (ready) void deliver('', 'comments');
  };
  useEffect(() => onSendComments(key, () => sendWithComments.current()), [key]);

  // The thread is open: what was sent while it opened goes now, once. Editing
  // the text or Esc took `pending` back, so the text is the one Enter was pressed on.
  useEffect(() => {
    if (!pending) return;
    if (failed) setPending(null);
    else if (ready) {
      setPending(null);
      void deliver(text.trim(), 'send', pending.seen);
    }
    // `deliver` and `text` are this render's: the one in which the thread opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pending, ready, failed]);

  // Shown above the box until the model takes them, as Codex's TUI previews
  // pending steers above its composer (`pending_input_preview.rs`).
  const waitingSteers = running ? steers.filter((steer) => steer.turnId === running.id) : [];

  const pickItem = (item: MenuItem) => {
    const next = menu.choose(text, item);
    if (!next) return;
    setText(next.text);
    setCursorAt(next.cursor);
  };

  const pickMention = (file: FoundFile) => {
    const next = attach.choose(text, file);
    if (!next) return;
    setText(next.text);
    setCursorAt(next.cursor);
  };

  // Shown only in an empty box with nothing attached, while no turn runs.
  const offered = !running && !text && !attach.any && !commented && suggestion ? suggestion : null;
  return (
    <div className={`composer${attach.dragging ? ' dropping' : ''}`} {...attach.dropHandlers}>
      {pending && !running && !failed && (
        <div className="working" data-testid="send-pending">
          <span className="spinner" aria-hidden>
            ✻
          </span>{' '}
          Opening the thread… your message is sent when it's open <span className="meta">(Esc to take it back)</span>
        </div>
      )}
      {running && (
        <div className="working" data-testid="working">
          <span className="spinner" aria-hidden>
            ✻
          </span>{' '}
          <span className="doing">{waiting ? waitingLabel(waiting) : statusLine(running)}</span>
          {commandStarted !== null && (
            <span data-testid="command-time"> · {workedFor(Math.max(0, now - Math.max(commandStarted, answeredAt.current)))}</span>
          )}
          {running.startedAt ? (
            <span className="turn-time">
              {commandStarted !== null && 'turn '}
              {workedFor(Math.max(0, now - running.startedAt * 1000))}
            </span>
          ) : null}
        </div>
      )}
      {queued.length > 0 && (
        <ul className="queued" data-testid="queued" aria-label="Queued: each goes out once the turn before it completes">
          {queued.map((q) => (
            <li key={q.id}>
              <span className="queued-text">{heldLabel(q)}</span>
              <button
                className="icon-button"
                aria-label="Remove queued message"
                title="Remove"
                onClick={() => setQueued((now) => now.filter((x) => x.id !== q.id))}
              >
                ×
              </button>
            </li>
          ))}
        </ul>
      )}
      {waitingSteers.length > 0 && (
        <ul className="steers-waiting" data-testid="steers-waiting" aria-label="Koda reads these at its next step">
          {waitingSteers.map((steer) => (
            <li key={steer.id}>{heldLabel(steer)}</li>
          ))}
        </ul>
      )}
      {error && <p className="problem">{error}</p>}
      {dictate.card}
      {dictate.problem}
      {dictate.status}
      <MentionList attach={attach} onPick={pickMention} />
      <CommandList menu={menu} onPick={pickItem} />
      <AttachmentChips attach={attach} />
      {recallHistory.search}
      <div className={`composer-row${draft.comments.length ? ' commented' : ''}`}>
        <CommentChips box={key} onFile={onCommentedFile} />
        {dictate.listening ? (
          <ListeningRow
            dictate={dictate}
            shows={dictate.listening}
            text={text}
            label={label ?? 'Prompt'}
            add={<AttachButton attach={attach} />}
            canSend={attach.any || commented}
            onSend={sendDictated}
            onQueue={running ? queueDictated : undefined}
            // Typed into since Enter: it isn't the prompt that was sent any more.
            onMore={() => setPending(null)}
            onPasteFiles={attach.onPaste}
          />
        ) : (
          <AttachButton attach={attach} />
        )}
        <textarea
          ref={box}
          hidden={dictating}
          value={text}
          rows={1}
          placeholder={running ? 'Add to what Koda is doing… ⌘↩ to queue' : (offered ?? placeholder ?? 'Ask Koda…')}
          data-suggestion={offered ?? undefined}
          aria-label={label ?? 'Prompt'}
          // A card waiting above takes Esc from here (RequestCards).
          data-prompt-box
          onPaste={attach.onPaste}
          onChange={(e) => {
            setText(e.target.value);
            recallHistory.typed();
            dictate.read();
            attach.typed(e.target.value, e.target.selectionStart);
            menu.typed(e.target.value, e.target.selectionStart);
            // Changed since Enter: it isn't the prompt that was sent any more.
            setPending(null);
          }}
          onClick={(e) => {
            attach.typed(text, e.currentTarget.selectionStart);
            menu.typed(text, e.currentTarget.selectionStart);
          }}
          onBlur={() => {
            attach.closeSearch();
            menu.close();
          }}
          onKeyDown={(e) => {
            const firstEsc = escAt.current;
            escAt.current = null;
            const listed = menu.listKey(e, text) || attach.listKey(e, text);
            if (listed !== false) {
              e.preventDefault();
              if (listed !== true) {
                setText(listed.text);
                setCursorAt(listed.cursor);
              }
              return;
            }
            // ↑ in an empty box takes the newest queued prompt back to edit,
            // with what was attached to it, as Claude Code's Up does.
            if (e.key === 'ArrowUp' && !e.shiftKey && !e.altKey && !e.metaKey && !e.ctrlKey && queued.length && !text) {
              e.preventDefault();
              const last = queued[queued.length - 1];
              setQueued(queued.slice(0, -1));
              edit((d) => withBack(d, [last]));
              setCursorAt(last.text.length);
              return;
            }
            // While the model's question waits, ⌘↩ is the question card's
            // Submit (RequestCards), not the box's.
            if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && waiting === 'item/tool/requestUserInput') return;
            // So it is the Send of a message to another thread, but not where
            // something is typed here: that is queued, and the message waits.
            if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && messageWaits && !text.trim()) return;
            // ⌘↩ while a turn runs queues the prompt for after it.
            if (e.key === 'Enter' && e.metaKey && !e.nativeEvent.isComposing && running) {
              e.preventDefault();
              // Held: the press that came first queued it, or sent a comment from its box.
              if (!e.repeat) queue();
              return;
            }
            if (recallHistory.key(e, text)) return;
            // Tab or → takes the suggestion; Enter alone doesn't send it.
            if (offered && ((e.key === 'Tab' && !e.shiftKey) || e.key === 'ArrowRight') && !e.altKey && !e.metaKey && !e.ctrlKey) {
              e.preventDefault();
              setText(offered);
              setCursorAt(offered.length);
              return;
            }
            // Enter that confirms an input method's candidate doesn't send.
            if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && e.keyCode !== 229) {
              e.preventDefault();
              // Held: the press that came first sent it, or picked the prompt
              // that is in the box now.
              if (!e.repeat) send();
            } else if (e.key === 'Escape' && windowOpen()) {
              // It closes the window, as in Codex, whose Esc stops a turn only with nothing open.
              return;
            } else if (e.key === 'Escape' && pending) {
              e.preventDefault();
              setPending(null);
            } else if (e.key === 'Escape' && running && !waiting && !cardAbove) {
              // While a card waits, Esc is the card's (stop, skip or cancel).
              e.preventDefault();
              // Held: the press that came first closed what was open.
              if (!e.repeat) stop();
            } else if (e.key === 'Escape' && !e.repeat && !running && !waiting && !cardAbove && rewind && onCommand && !text.trim() && !attach.any && !commented) {
              // Esc twice on the empty box: `/rewind`, as if typed, as Claude Code's.
              const now = Date.now();
              if (firstEsc !== null && now - firstEsc <= DOUBLE_ESC_MS) {
                e.preventDefault();
                setError(notHere(rewind) ?? onCommand(rewind, ''));
              } else {
                escAt.current = now;
              }
            }
          }}
        />
        {dictate.button}
        {dictating ? null : running ? (
          <button className="send stop" aria-label="Stop" title="Stop (Esc)" onClick={stop}>
            <span className="stop-square" aria-hidden />
          </button>
        ) : (
          <button className="send" aria-label="Send" title="Send (Enter)" onClick={() => send()} disabled={!ready || (!text.trim() && !attach.any && !commented)}>
            <ReturnIcon />
          </button>
        )}
      </div>
      {foot && (
        <div className="composer-foot">
          <div className="foot-left">{dictating ? <DictationHint running={running !== undefined} /> : footLeft}</div>
          <div className="foot-right">{foot}</div>
        </div>
      )}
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
