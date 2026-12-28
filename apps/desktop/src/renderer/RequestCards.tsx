// What Koda is waiting on you for, above the prompt box: an approval, a
// question, the loop cap, or an MCP server's request. The choices are the
// TUI's (y, s, n, f, esc), as buttons.
import { createContext, type ReactNode, type RefObject, useContext, useEffect, useRef, useState } from 'react';
import type { CommandReading, FileUpdateChange, FolderAccessRequest, HeldBackCommand, MacAppsRequest, ThreadMessageRequest } from '../protocol/types.gen';
import { homeShort } from './BackgroundTasks';
import { FileIcon, FolderIcon } from './Icons';
import { call } from './bridge';
import { useModelName } from './jobs';
import { DiffText } from './Markdown';
import { FileLinks } from './ThreadMessage';
import { approvalQuestion, elicitationEscape, folderQuestion, formContent, formFields, macAppsQuestion, messageQuestion, type Pending, recommendation } from './requests';
import { pauseActiveGoal } from './stop';
import { useSandbox } from './sandboxed';

interface Props {
  requests: Pending[];
  onAnswer(id: number | string, result: unknown): Promise<void>;
  /** What shows the sub-agent whose thread is `threadId`, if it can be shown. */
  viewAgent?(threadId: string): (() => void) | undefined;
}

/** The oldest request first: one at a time, as the TUI asks them. */
export function Requests({ requests, onAnswer, viewAgent }: Props) {
  const first = requests[0];
  if (!first) return null;
  return (
    <div className="requests" data-testid="request">
      {requests.length > 1 && <div className="meta">{requests.length - 1} more waiting</div>}
      <RequestCard key={String(first.id)} request={first} onAnswer={(result) => onAnswer(first.id, result)} viewAgent={viewAgent} />
    </div>
  );
}

function RequestCard({
  request,
  onAnswer,
  viewAgent,
}: { request: Pending; onAnswer(result: unknown): Promise<void> } & Pick<Props, 'viewAgent'>) {
  const [error, setError] = useState<string | null>(null);
  const element = useRef<HTMLDivElement>(null);
  const send = (result: unknown) => onAnswer(result).catch((e: Error) => setError(e.message));
  const card = (() => {
    switch (request.method) {
      case 'item/toolCall/requestApproval':
        if (request.params.folderAccess) return <FolderApproval request={request.params.folderAccess} send={send} />;
        if (request.params.macApps) return <MacAppsApproval request={request.params.macApps} send={send} />;
        if (request.params.threadMessage) return <MessageApproval message={request.params.threadMessage} send={send} />;
        return <Approval params={request.params} send={send} viewAgent={viewAgent} />;
      case 'item/tool/requestUserInput':
        return <Question params={request.params} send={send} />;
      case 'turn/loopCap/requestDecision':
        return <LoopCap params={request.params} send={send} />;
      case 'mcpServer/elicitation/request':
        return <Elicitation params={request.params} send={send} />;
    }
  })();
  return (
    <>
      <div className="needs-input">
        <span className="needs-dot" aria-hidden />
        <span className="needs-label">Needs your input</span>
      </div>
      <div className={ASKS.has(request.method) ? 'request-card asks' : 'request-card'} ref={element}>
        <CardElement.Provider value={element}>{card}</CardElement.Provider>
        {error && <p className="problem">{error}</p>}
      </div>
    </>
  );
}

/** The requests drawn as a question with a row for each answer. */
const ASKS = new Set<Pending['method']>(['item/tool/requestUserInput', 'item/toolCall/requestApproval']);

type Send = (result: unknown) => Promise<void>;

/** The card on screen, so its keys can tell which pane they were pressed in. */
const CardElement = createContext<RefObject<HTMLDivElement | null> | null>(null);

/** Where a card's keys count: a thread's pane, and a side chat inside it. */
const SCOPE = '[data-request-scope]';

/** Something open over the panes, which a key closes before it reaches a card. */
const COVERING = '[role="menu"], [role="dialog"], .overlay';

function isTextField(el: Element): boolean {
  if ((el as HTMLElement).isContentEditable) return true;
  const tag = el.tagName;
  if (tag === 'TEXTAREA' || tag === 'SELECT') return true;
  return tag === 'INPUT' && !['checkbox', 'radio', 'button', 'submit'].includes((el as HTMLInputElement).type);
}

/**
 * Whether a key is the card's to answer. A key belongs to the pane it was
 * pressed in, as keys in Claude Code's split view go to the pane in focus,
 * and the nearest thing that takes it wins: a key from the other pane, from
 * the side chat (or from the thread around it), from a text field of its
 * own (Find, Rename, the terminal, an editor), or while a menu or dialog is
 * open, isn't the card's; nor is one something nearer already handled (the
 * / and @ lists, the prompt box taking back a prompt). The prompt box
 * itself leaves the key to the card, since that's where focus is when a
 * card comes up. With focus on nothing (after a button that answered went
 * away), the key goes to the pane in front.
 */
function cardOwnsKey(e: KeyboardEvent, card: HTMLElement): boolean {
  if (e.defaultPrevented || e.isComposing) return false;
  const doc = card.ownerDocument;
  const scope = card.closest(SCOPE);
  if (!scope) return false;
  const target = e.target as Element | null;
  if (!target || target === doc.body || target === doc.documentElement) {
    if (scope.parentElement?.closest(SCOPE)) return false;
    const pane = scope.closest('.pane');
    if (pane && !pane.classList.contains('focused') && doc.querySelectorAll('.pane').length > 1) return false;
  } else {
    if (target.closest(SCOPE) !== scope) return false;
    if (!card.contains(target) && isTextField(target) && !target.closest('[data-prompt-box]')) return false;
  }
  return Array.from(doc.querySelectorAll(COVERING)).every((open) => open.contains(card));
}

/** Answer by letter: `pick` one of the first `count` answers, unless a text field has the key. */
function useAnswerLetters(count: number, pick: (at: number) => void) {
  useAnswerKeys(count, 'A', pick);
}

/** The answers' keys, from `first` on: A, B and C, or 1, 2 and 3. */
function useAnswerKeys(count: number, first: string, pick: (at: number) => void) {
  const pressed = useRef(-1);
  useCardKey(
    (e) => {
      const typing = e.repeat || e.metaKey || e.ctrlKey || e.altKey || (e.target && isTextField(e.target as Element));
      const at = typing ? -1 : e.key.length === 1 ? e.key.toUpperCase().charCodeAt(0) - first.charCodeAt(0) : -1;
      pressed.current = at < count ? at : -1;
      return pressed.current >= 0;
    },
    () => pick(pressed.current),
  );
}

/**
 * Answer with `act` when `key` is pressed and the key is the card's. It
 * listens on the card's window, which hears a key after the page's own
 * handlers, so a list or field that took the key first (and said so with
 * `preventDefault`) wins; a menu or dialog listening on the window too may
 * hear it after the card, so `cardOwnsKey` looks for one open instead. A
 * popped-out side chat's card listens on its own window.
 */
function useCardKey(key: (e: KeyboardEvent) => boolean, act: () => void) {
  const card = useContext(CardElement);
  useEffect(() => {
    const view = card?.current?.ownerDocument.defaultView;
    if (!view) return;
    const onKey = (e: KeyboardEvent) => {
      if (!key(e) || !card?.current || !cardOwnsKey(e, card.current)) return;
      e.preventDefault();
      act();
    };
    view.addEventListener('keydown', onKey);
    return () => view.removeEventListener('keydown', onKey);
  });
}

/** Esc answers what the TUI's Esc does. */
function useEscape(onEscape: () => void) {
  // Held: the press that came first closed what was open over it.
  useCardKey((e) => e.key === 'Escape' && !e.repeat, onEscape);
}

/** `text` with what stands in backticks as code. */
function WithCode({ text }: { text: string }) {
  // Every other part was between two backticks.
  return text.split('`').map((part, i) => (i % 2 ? <code key={i}>{part}</code> : part));
}

interface Answering {
  /** Above the question: who asks, and what shows what it is doing. */
  agent?: string;
  onViewAgent?(): void;
  question: string;
  why?: string;
  reading?: CommandReading;
  /** Under the command: where it runs. */
  where?: ReactNode;
  changes?: readonly FileUpdateChange[];
  answers: ReadonlyArray<{ label: string; description: string }>;
  /** The answer Cmd+Enter takes at first, or none (-1). */
  first: number;
  /** Whether the last row takes an answer in words. */
  words: boolean;
  foot: string;
  onPick(at: number): void;
  onTell(text: string): void;
  onEscape(): void;
}

/**
 * A question about a command with a row for each answer: what the model says
 * it is for, what Koda reads in the command itself, and the command behind a
 * click. A danger is named in what Koda reads, so nobody has to open the
 * command to see it, and then no answer is marked. A click or a letter
 * answers, and Cmd+Enter takes the marked one, as in `Question`.
 */
function CommandCard({ agent, onViewAgent, question, why, reading, where, changes, answers, first, words, foot, onPick, onTell, onEscape }: Answering) {
  const [open, setOpen] = useState(false);
  const [instead, setInstead] = useState('');
  const [marked, setMarked] = useState(first);
  useEscape(onEscape);
  const tell = () => {
    if (instead.trim()) onTell(instead.trim());
  };
  useCardKey(
    (e) => e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !e.repeat,
    () => (answers[marked] ? onPick(marked) : tell()),
  );
  const pressed = useRef(-1);
  const box = useRef<HTMLInputElement>(null);
  const rows = answers.length + (words ? 1 : 0);
  useCardKey(
    (e) => {
      // A key still held from the card before this one answers nothing.
      const typing = e.repeat || e.metaKey || e.ctrlKey || e.altKey || (e.target && isTextField(e.target as Element));
      pressed.current = typing ? -1 : Array.from({ length: rows }, (_, i) => letter(i)).indexOf(e.key.toUpperCase());
      return pressed.current >= 0;
    },
    () => (answers[pressed.current] ? onPick(pressed.current) : box.current?.focus()),
  );
  const danger = reading?.lines.some((line) => line.tone === 'warning');
  return (
    <div className="approval">
      {agent && (
        <div className="request-agent approval-agent">
          <span>🤖 {agent} asks</span>
          {onViewAgent && (
            <button className="link" onClick={onViewAgent}>
              View agent
            </button>
          )}
        </div>
      )}
      <div className="approval-head">
        <strong>{question}</strong>
        {why && <span className="meta approval-why">{why}</span>}
      </div>
      {reading && (
        <div className={danger ? 'approval-reading danger' : 'approval-reading'} data-testid="approval-reading">
          <span className="meta">Koda read the command</span>
          {reading.lines.map((line) => (
            <div key={line.text} className={`approval-line ${line.tone}`}>
              <span aria-hidden>{line.tone === 'warning' ? '⚠' : line.tone === 'clear' ? '✓' : '›'}</span>
              <span>
                <WithCode text={line.text} />
              </span>
            </div>
          ))}
          <button className="approval-show" aria-expanded={open} onClick={() => setOpen(!open)}>
            {open ? 'Hide the command' : 'Show the command'}
          </button>
          {open && (
            <div className="approval-command" data-testid="approval-command">
              {reading.steps.map((step, i) => (
                <pre key={i}>{step}</pre>
              ))}
              <span className="meta">{where}</span>
            </div>
          )}
        </div>
      )}
      {(changes ?? []).map((change) => (
        <pre key={change.path} className="tool-diff">
          <DiffText text={change.diff} />
        </pre>
      ))}
      <div role="group" aria-label={question}>
        {answers.map((answer, i) => (
          <button
            key={answer.label}
            className="choice"
            aria-current={marked === i ? 'true' : undefined}
            onFocus={() => setMarked(i)}
            // Not a double click's second: the next request may be under the pointer by then.
            onClick={(e) => e.detail <= 1 && onPick(i)}
          >
            <span className="choice-letter" aria-hidden>
              {letter(i)}
            </span>
            <span className="choice-text">
              {answer.label}
              <span className="choice-description">
                <WithCode text={answer.description} />
              </span>
            </span>
          </button>
        ))}
        {words && (
          <label className="choice other" aria-current={marked === answers.length ? 'true' : undefined}>
            <span className="choice-letter" aria-hidden>
              {letter(answers.length)}
            </span>
            <input
              ref={box}
              aria-label="What Koda should do instead"
              placeholder="Tell Koda what to do instead"
              value={instead}
              onFocus={() => setMarked(answers.length)}
              onChange={(e) => setInstead(e.target.value)}
              // Esc leaves the box, as it does any other; a second one answers.
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing) return;
                if (e.key === 'Enter' && !e.metaKey && !e.ctrlKey) tell();
                if (e.key === 'Escape') {
                  e.preventDefault();
                  e.currentTarget.blur();
                }
              }}
            />
          </label>
        )}
      </div>
      <div className="meta approval-esc">{foot}</div>
    </div>
  );
}

/** Where a command runs, under its text. */
function Where({ outside, background, cwd }: { outside: boolean; background: boolean; cwd?: string | null }) {
  const sandbox = useSandbox();
  return (
    <>
      {!sandbox
        ? 'Koda has no sandbox here: it can reach all your files and the network.'
        : outside
          ? 'Outside the sandbox it can reach all your files and the network.'
          : 'It runs inside the sandbox.'}
      {background && ' It runs in the background.'}
      {cwd && (
        <>
          {' '}
          It starts in <code>{cwd}</code>.
        </>
      )}
    </>
  );
}

/** An approval the turn waits for. */
function Approval({
  params,
  send,
  viewAgent,
}: { params: Extract<Pending, { method: 'item/toolCall/requestApproval' }>['params']; send: Send } & Pick<Props, 'viewAgent'>) {
  const { question, why, answers, marked } = approvalQuestion(params);
  const agent = params.agent && `${params.agent.name}${params.agent.id ? ` ${params.agent.id}` : ''}`;
  return (
    <CommandCard
      agent={agent ?? undefined}
      onViewAgent={params.agent?.threadId ? viewAgent?.(params.agent.threadId) : undefined}
      question={question}
      why={why}
      reading={params.reading ?? undefined}
      where={
        params.networkApprovalContext ? (
          'It stays inside the sandbox. Only this address opens.'
        ) : (
          <Where outside={params.outsideSandbox ?? false} background={params.background ?? false} cwd={params.cwd} />
        )
      }
      changes={params.changes}
      answers={answers}
      first={marked}
      words={!params.agent?.id}
      foot={`Esc ${params.agent ? 'refuses it' : 'stops Koda'}`}
      onPick={(at) => void send(answers[at].response)}
      onTell={(feedback) => void send({ decision: { declineWithFeedback: { feedback } } })}
      // Esc stops the turn, pausing an active goal first, as the TUI's Esc does
      // (the turn waits on this answer, so it can't end on its own meanwhile);
      // for a sub-agent's request it refuses just that call.
      onEscape={() => {
        if (params.agent) return void send({ decision: 'decline' });
        void pauseActiveGoal(call, params.threadId).then(() => send({ decision: 'cancel' }));
      }}
    />
  );
}

/** The longest text and words that a message has, as the server takes them. */
const MAX_MESSAGE = 2_000;
const MAX_WORDS = 4_000;

const MESSAGE_ANSWERS = ['Send', 'Change the text first', 'Don’t send'];

/**
 * A message to another thread, whole, before it goes: Claude Code shows one to
 * another project the same way. There is no answer that covers the next one.
 */
function MessageApproval({ message, send }: { message: ThreadMessageRequest; send: Send }) {
  const model = useModelName(message.modelProvider, message.model);
  const { question, where, stays } = messageQuestion(message, model);
  const [changing, setChanging] = useState(false);
  const [marked, setMarked] = useState(0);
  const [text, setText] = useState(message.text);
  const [words, setWords] = useState(message.request ?? '');
  const sendChanged = () => {
    if (!text.trim()) return;
    void send({ decision: { acceptWithMessage: { text: text.trim(), ...(words.trim() ? { request: words.trim() } : {}) } } });
  };
  const pick = (at: number) => {
    if (at === 1) return setChanging(true);
    void send({ decision: at === 0 ? 'accept' : 'decline' });
  };
  // As it was asked, with Send marked again: what is on screen is what goes.
  const goBack = () => {
    setChanging(false);
    setMarked(0);
  };
  useEscape(() => (changing ? goBack() : pick(2)));
  useCardKey(
    (e) => e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !e.repeat,
    () => (changing ? sendChanged() : pick(marked)),
  );
  useAnswerLetters(changing ? 0 : MESSAGE_ANSWERS.length, pick);
  return (
    <div className="approval" data-testid="message-approval">
      <div className="approval-head">
        <strong>{question}</strong>
        <span className="meta">{where}</span>
      </div>
      <div className="passed-text">
        {changing ? (
          <>
            <label>
              <span className="meta">Your words</span>
              <textarea rows={2} value={words} maxLength={MAX_WORDS} placeholder="None go along" onChange={(e) => setWords(e.target.value)} />
            </label>
            <label>
              <span className="meta">Written by Koda</span>
              <textarea autoFocus rows={5} value={text} maxLength={MAX_MESSAGE} onChange={(e) => setText(e.target.value)} />
            </label>
          </>
        ) : (
          <>
            {message.request && (
              <>
                <span className="meta">Your words</span>
                <blockquote>{message.request}</blockquote>
              </>
            )}
            <span className="meta">Written by Koda</span>
            <p>{message.text}</p>
          </>
        )}
      </div>
      <dl className="passed-facts">
        {(message.files ?? []).length > 0 && (
          <>
            <dt>Goes along</dt>
            <dd>
              <FileLinks files={message.files ?? []} />
            </dd>
          </>
        )}
        <dt>From</dt>
        <dd>{[message.fromThreadName, message.fromProjectName].filter(Boolean).join(' · ')}</dd>
        {message.cwd && (
          <>
            <dt>Works in</dt>
            <dd>{homeShort(message.cwd)}</dd>
          </>
        )}
        <dt>Stays here</dt>
        <dd>{stays}</dd>
      </dl>
      {changing ? (
        <div className="actions passed-actions">
          <button className="primary" disabled={!text.trim()} onClick={sendChanged}>
            Send
          </button>
          <button onClick={goBack}>Back</button>
        </div>
      ) : (
        <div className="passed-answers" role="group" aria-label={question}>
          {MESSAGE_ANSWERS.map((answer, i) => (
            <button
              key={answer}
              className="choice"
              aria-current={marked === i ? 'true' : undefined}
              onFocus={() => setMarked(i)}
              onClick={(e) => e.detail <= 1 && pick(i)}
            >
              <span className="choice-letter" aria-hidden>
                {letter(i)}
              </span>
              <span className="choice-text">{answer}</span>
            </button>
          ))}
        </div>
      )}
      <div className="meta approval-esc">{changing ? '⌘↵ sends · Esc goes back' : 'Only you can answer this, in Auto too · ⌘↵ sends · Esc doesn’t'}</div>
    </div>
  );
}

/**
 * Whether this thread may read what is closed to it. Only the user answers, in
 * every mode, and nothing covers the next one.
 */
function FolderApproval({ request, send }: { request: FolderAccessRequest; send: Send }) {
  const model = useModelName(request.modelProvider, request.model);
  const { question, goes, answers } = folderQuestion(request, model);
  const [marked, setMarked] = useState(0);
  const pick = (at: number) => void send({ decision: answers[at].decision });
  useEscape(() => void send({ decision: 'decline' }));
  useCardKey(
    (e) => e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !e.repeat,
    () => pick(marked),
  );
  useAnswerLetters(answers.length, pick);
  return (
    <div className="approval" data-testid="folder-approval">
      <div className="approval-head">
        <strong>{question}</strong>
        <span className="meta">“{request.reason}”</span>
      </div>
      <ul className="private-paths">
        {request.paths.map(({ path, kind }) => (
          <li key={path}>
            {kind === 'folder' ? <FolderIcon size={16} /> : <FileIcon size={16} />}
            <span>
              {homeShort(path)}
              {kind !== 'file' && <span className="meta">{kind === 'folder' ? ' and all that is in it' : ' (nothing is there)'}</span>}
            </span>
          </li>
        ))}
        <li className={request.localModel ? 'meta' : 'private-goes'}>{goes}</li>
      </ul>
      <div className="passed-answers" role="group" aria-label={question}>
        {answers.map(({ label, lasts }, i) => (
          <button
            key={label}
            className="choice"
            aria-current={marked === i ? 'true' : undefined}
            onFocus={() => setMarked(i)}
            onClick={(e) => e.detail <= 1 && pick(i)}
          >
            <span className="choice-letter" aria-hidden>
              {letter(i)}
            </span>
            <span className="choice-text">
              {label}
              {lasts && <span className="meta"> {lasts}</span>}
            </span>
          </button>
        ))}
      </div>
      <div className="meta approval-esc">Only you can answer this, in Auto too · read only · Esc keeps {request.paths.length > 1 ? 'them' : 'it'} closed</div>
    </div>
  );
}

/**
 * Whether Koda may read what one of the Mac's own apps keeps. Only the user
 * answers, in every mode. Esc and Not now are a no for this time.
 */
function MacAppsApproval({ request, send }: { request: MacAppsRequest; send: Send }) {
  const model = useModelName(request.modelProvider, request.model);
  const { question, leaves, goes, answers, details } = macAppsQuestion(request, model);
  const [marked, setMarked] = useState(0);
  // None is marked while Not now has the focus, so the keys mean that one then.
  const pick = (at: number) => void send({ decision: answers[at]?.decision ?? 'decline' });
  const notNow = () => pick(-1);
  useEscape(notNow);
  useCardKey(
    (e) => e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !e.repeat,
    () => pick(marked),
  );
  useAnswerKeys(answers.length, '1', pick);
  return (
    <div className="approval" data-testid="mac-apps-approval">
      <div className="approval-head">
        <strong>{question}</strong>
        <span className="meta">“{request.reason}”</span>
      </div>
      <div className={`mac-goes ${leaves ? 'private-goes' : 'stays'}`}>
        <span aria-hidden>{leaves ? '!' : '✓'}</span> {goes}
      </div>
      <div className="passed-answers" role="group" aria-label={question}>
        {answers.map(({ say, mark, then, description, decision }, i) => (
          <button
            key={decision}
            className="choice"
            aria-current={marked === i ? 'true' : undefined}
            onFocus={() => setMarked(i)}
            onClick={(e) => e.detail <= 1 && pick(i)}
          >
            <span className="choice-letter" aria-hidden>
              {i + 1}
            </span>
            <span className="choice-text">
              {say} <strong>{mark}</strong> {then}
              <span className="choice-description">{description}</span>
            </span>
          </button>
        ))}
      </div>
      <div className="mac-foot">
        <details className="context-items">
          <summary>
            <span>Details</span>
          </summary>
          <ul>
            {details.map(({ about, text }) => (
              <li key={about}>
                <strong>{about}</strong> {text}
              </li>
            ))}
          </ul>
        </details>
        <button onFocus={() => setMarked(-1)} onClick={notNow}>
          Not now <span className="meta">Esc</span>
        </button>
      </div>
    </div>
  );
}

/** What a held-back command can be answered with. */
const HELD_ANSWERS = [
  { label: 'Allow once', description: 'Koda tries this command again' },
  { label: 'Leave it', description: 'It stays held back' },
];

/**
 * A command the second model held back in Auto. Nothing waits for an answer:
 * Koda was told why and goes on without it. Allowed, that very command runs
 * once, as "Allow once" in Claude Code's desktop app. The oldest shows first:
 * Koda goes on meanwhile, and the card mustn't change under the pointer.
 */
export function HeldBack({ threadId, commands, runningTurn }: { threadId: string; commands: readonly HeldBackCommand[]; runningTurn?: string }) {
  const [error, setError] = useState<string | null>(null);
  const element = useRef<HTMLDivElement>(null);
  const command = commands[0];
  if (!command) return null;
  const run = (done: Promise<unknown>) => {
    setError(null);
    done.catch((e: Error) => setError(e.message));
  };
  const answer = (allow: boolean) => call('thread/heldBack/answer', { threadId, itemId: command.itemId, allow });
  // Their words empty the list, as any prompt does.
  const tell = async (text: string) => {
    const input = [{ type: 'text' as const, text, typed: true }];
    if (runningTurn) {
      try {
        return void (await call('turn/steer', { threadId, expectedTurnId: runningTurn, input }));
      } catch {
        // The turn ended meanwhile: this starts the next one.
      }
    }
    await call('turn/start', { threadId, input });
  };
  return (
    <div className="requests" data-testid="held-back">
      {commands.length > 1 && <div className="meta">{commands.length - 1} more held back</div>}
      <div className="needs-input">
        <span className="needs-dot" aria-hidden />
        <span className="needs-label">Held back</span>
      </div>
      <div className="request-card asks" ref={element}>
        <CardElement.Provider value={element}>
          <CommandCard
            key={command.itemId}
            question={command.question ?? 'Run this command?'}
            why={`Held back by the second model: ${command.heldBecause}`}
            reading={command.reading}
            where={<Where outside={command.outsideSandbox} background={command.background} cwd={command.cwd} />}
            answers={HELD_ANSWERS}
            first={-1}
            words
            foot="Koda already goes on without it. Esc leaves it."
            onPick={(at) => run(answer(at === 0))}
            onTell={(text) => run(tell(text))}
            onEscape={() => run(answer(false))}
          />
        </CardElement.Provider>
        {error && <p className="problem">{error}</p>}
      </div>
    </div>
  );
}

/** The letter a choice goes by: A, B, C… */
const letter = (i: number) => String.fromCharCode(65 + i);

/**
 * The model's question, as Claude Code's desktop app asks one: a lettered
 * choice per row, each with what it means, and "Something else" to type an
 * answer. A click answers. The first choice, the one the model recommends,
 * starts marked, as in Codex's `request_user_input`, so Cmd+Enter takes it;
 * a choice's letter answers too, except while typing. Skip, or Esc, lets
 * Koda go on without an answer.
 */
function Question({ params, send }: { params: Extract<Pending, { method: 'item/tool/requestUserInput' }>['params']; send: Send }) {
  const options = params.options;
  // The marked choice's index; `options.length` is "Something else".
  const [marked, setMarked] = useState(0);
  const [other, setOther] = useState('');
  const answer = (text: string) => {
    if (text) void send({ answer: text });
  };
  const skip = () => void send({ answer: '' });
  useEscape(skip);
  // Cmd+Enter takes the marked one, from the same places Esc skips.
  useCardKey((e) => e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !e.repeat, () => answer(options[marked]?.label ?? other.trim()));
  const pressed = (e: KeyboardEvent) => {
    if (e.repeat || e.metaKey || e.ctrlKey || e.altKey || (e.target && isTextField(e.target as Element))) return -1;
    const at = e.key.length === 1 ? e.key.toUpperCase().charCodeAt(0) - 65 : -1;
    // The last letter is "Something else": there is none without choices.
    return options.length > 0 && at <= options.length ? at : -1;
  };
  const picked = useRef(-1);
  const box = useRef<HTMLInputElement>(null);
  useCardKey((e) => (picked.current = pressed(e)) >= 0, () => {
    if (picked.current < options.length) answer(options[picked.current].label);
    else box.current?.focus();
  });
  return (
    <div className="question">
      <div className="question-text">{params.question}</div>
      <div role="group" aria-label={params.question}>
        {options.map((option, i) => {
          const { label, recommended } = recommendation(option.label);
          return (
            <button
              key={`${i}-${option.label}`}
              className="choice"
              aria-current={marked === i ? 'true' : undefined}
              onFocus={() => setMarked(i)}
              // Not a double click's second: the next question may be under the pointer by then.
              onClick={(e) => e.detail <= 1 && answer(option.label)}
            >
              <span className="choice-letter" aria-hidden>
                {letter(i)}
              </span>
              <span className="choice-text">
                {label}
                {recommended && <span className="choice-badge">Recommended</span>}
                {option.description && <span className="choice-description">{option.description}</span>}
              </span>
            </button>
          );
        })}
        <label className="choice other" aria-current={marked === options.length ? 'true' : undefined}>
          {options.length > 0 && (
            <span className="choice-letter" aria-hidden>
              {letter(options.length)}
            </span>
          )}
          <input
            ref={box}
            aria-label="Your answer"
            placeholder={options.length ? 'Something else' : 'Type your answer'}
            value={other}
            onFocus={() => setMarked(options.length)}
            // Left empty, it is no answer for Cmd+Enter to take.
            onBlur={() => !other.trim() && setMarked(0)}
            onChange={(e) => setOther(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.metaKey && !e.ctrlKey && !e.nativeEvent.isComposing) answer(other.trim());
            }}
          />
        </label>
      </div>
      <div className="question-foot">
        {/* Not a double click's second, as on a choice. */}
        <button className="question-skip" aria-keyshortcuts="Escape" onClick={(e) => e.detail <= 1 && skip()}>
          Skip <kbd aria-hidden>esc</kbd>
        </button>
      </div>
    </div>
  );
}

function LoopCap({ params, send }: { params: Extract<Pending, { method: 'turn/loopCap/requestDecision' }>['params']; send: Send }) {
  // Esc ends the turn, pausing an active goal first, as the TUI's Esc does.
  useEscape(() => void pauseActiveGoal(call, params.threadId).then(() => send({ decision: 'stop' })));
  return (
    <>
      <div className="request-head">
        ⚠ Koda has taken {params.cap} steps in this turn. Go on?
      </div>
      {params.recentTools.length > 0 && <div className="meta">Lately: {params.recentTools.join(', ')}</div>}
      <div className="actions">
        <button className="primary" onClick={() => void send({ decision: 'continue50' })}>
          50 more
        </button>
        <button onClick={() => void send({ decision: 'continue200' })}>200 more</button>
        <button onClick={() => void send({ decision: 'stop' })}>Stop</button>
      </div>
    </>
  );
}

function Elicitation({
  params,
  send,
}: {
  params: Extract<Pending, { method: 'mcpServer/elicitation/request' }>['params'];
  send: Send;
}) {
  const fields = params.url ? [] : formFields(params.requestedSchema);
  const [values, setValues] = useState<Record<string, string | boolean>>({});
  useEscape(() => void send(elicitationEscape(params)));
  let host = '';
  try {
    host = params.url ? new URL(params.url).host : '';
  } catch {
    // Not a URL: shown as text.
  }
  const content = formContent(fields, values);
  return (
    <>
      <div className="request-head">
        <strong>{params.serverName}</strong> {params.message}
      </div>
      {params.url ? (
        <p>
          It asks you to open{' '}
          <a href={params.url} target="_blank" rel="noreferrer" title={params.url}>
            {host || params.url}
          </a>
          , then say when you're done.
        </p>
      ) : (
        <div className="form">
          {fields.map((field) => (
            <label key={field.name} title={field.description}>
              <span>
                {field.title}
                {field.required ? ' *' : ''}
              </span>
              {field.kind === 'boolean' ? (
                <input
                  type="checkbox"
                  checked={Boolean(values[field.name])}
                  onChange={(e) => setValues({ ...values, [field.name]: e.target.checked })}
                />
              ) : field.kind === 'enum' ? (
                <select value={String(values[field.name] ?? '')} onChange={(e) => setValues({ ...values, [field.name]: e.target.value })}>
                  <option value="">—</option>
                  {field.options.map((o) => (
                    <option key={o}>{o}</option>
                  ))}
                </select>
              ) : (
                <input
                  inputMode={field.kind === 'string' ? undefined : 'decimal'}
                  value={String(values[field.name] ?? '')}
                  onChange={(e) => setValues({ ...values, [field.name]: e.target.value })}
                />
              )}
            </label>
          ))}
        </div>
      )}
      <div className="actions">
        <button
          className="primary"
          disabled={!params.url && content === null}
          onClick={() => void send(params.url ? { action: 'accept' } : { action: 'accept', content })}
        >
          {params.url ? 'Done' : 'Send'}
        </button>
        <button onClick={() => void send({ action: 'decline' })}>Decline</button>
        <button onClick={() => void send({ action: 'cancel' })}>Cancel</button>
      </div>
    </>
  );
}
