// The microphone in a prompt box, as Claude's desktop app has one: beside Send
// or Stop until it is pressed (or ⌘D), then a second row in the box with how
// loud it is, a gray square that ends the dictation, and Send. A running
// turn's own Stop steps aside meanwhile, so there is one square, and it never
// stops the turn. What is said is kept in `dictation.ts`.
import { type ClipboardEvent, type KeyboardEvent, type ReactNode, type RefObject, useEffect, useLayoutEffect, useRef, useSyncExternalStore } from 'react';
import { type Dictated, dictation, type DictationBox, LEVELS, type Listening, useDictationOffered } from './dictation';
import { MicrophoneIcon, ReturnIcon } from './Icons';
import type { MicrophoneProblem } from './microphone';
import { windowOpen } from './useDialog';

/** The prompt boxes on screen that can be dictated in, for ⌘D. */
interface OnScreen {
  key: string;
  element(): HTMLElement | null;
  toggle(): void;
}
const onScreen = new Set<OnScreen>();

/**
 * The box ⌘D pressed at `target` is for: the one of the part of the window it
 * was pressed in (a side chat is its own), else the focused pane's.
 */
function boxAt(target: EventTarget | null): OnScreen | undefined {
  const scopeOf = (at: EventTarget | null) => (at && 'closest' in at ? (at as Element).closest('[data-request-scope]') : null);
  const inScope = (scope: Element | null) => (scope ? [...onScreen].find((box) => scopeOf(box.element()) === scope) : undefined);
  return inScope(scopeOf(target)) ?? inScope(document.querySelector('.pane.focused') ?? document.querySelector('.pane'));
}

const fieldTaken = (el: Element) =>
  (el as HTMLElement).isContentEditable || el.tagName === 'TEXTAREA' || (el.tagName === 'INPUT' && !['checkbox', 'radio', 'button'].includes((el as HTMLInputElement).type));

/** Something open over the page, which takes Esc before anything under it. */
const menuOpen = (doc: Document) => doc.querySelector('[role="menu"], [role="dialog"], .overlay') !== null;

/** Keys for the whole window, once for each window a box is in. */
const windows = new Map<Window, number>();
function onWindowKey(e: globalThis.KeyboardEvent) {
  const active = dictation().active;
  if (e.key.toLowerCase() === 'd' && e.metaKey && !e.shiftKey && !e.altKey && !e.ctrlKey) {
    // Pressed while it listens, anywhere: it ends.
    const box = active === null && !windowOpen() ? boxAt(e.target) : undefined;
    if (active === null && !box) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.repeat) return;
    if (active !== null) void dictation().finish(active);
    else box!.toggle();
  } else if (e.key === 'Escape' && active !== null && !e.isComposing && !menuOpen(document) && !menuOpen((e.target as Node | null)?.ownerDocument ?? document)) {
    // Before a card's Esc and the turn's: this press ends the dictation and nothing else.
    e.preventDefault();
    e.stopPropagation();
    if (!e.repeat) dictation().cancel(active);
  }
}
/** The focus went to another field, or to a window over the page: what was said stays. */
function onWindowFocus(e: FocusEvent) {
  const active = dictation().active;
  const el = e.target as Element | null;
  if (active === null || !el || !('closest' in el)) return;
  if (el.closest('[data-dictating]') || !(fieldTaken(el) || el.closest('.overlay'))) return;
  void dictation().finish(active);
}
function hearWindow(w: Window): () => void {
  if (!windows.get(w)) {
    w.addEventListener('keydown', onWindowKey, true);
    w.addEventListener('focusin', onWindowFocus, true);
  }
  windows.set(w, (windows.get(w) ?? 0) + 1);
  return () => {
    const left = windows.get(w)! - 1;
    windows.set(w, left);
    if (left) return;
    windows.delete(w);
    w.removeEventListener('keydown', onWindowKey, true);
    w.removeEventListener('focusin', onWindowFocus, true);
  };
}

export interface PromptDictation {
  /** The microphone's button, or nothing while dictation isn't offered. */
  button: ReactNode;
  /** What the box shows in place of its text, or null while it doesn't listen. */
  listening: Listening | null;
  /** Said above the box: the microphone can't be used. */
  problem: ReactNode;
  /** For a screen reader. */
  status: ReactNode;
  /** End it, then do with the box's text what the key or button does. */
  endWith(act: (dictated: Dictated) => void): void;
  type(typed: string): void;
  stop(): void;
}

/**
 * Dictation in the prompt box `made` describes, whose text field is `field`.
 * `keep` says that the words still come to the box when it goes from the
 * screen.
 */
export function usePromptDictation(made: DictationBox, field: RefObject<HTMLTextAreaElement | null>, keep: boolean): PromptDictation {
  const offered = useDictationOffered();
  const store = dictation();
  const { key } = made;
  const listening = useSyncExternalStore(store.subscribe, () => store.listening(key));
  const problem = useSyncExternalStore(store.subscribe, () => store.problem(key));
  const ended = useSyncExternalStore(store.subscribe, () => store.ended(key));
  const box = useRef(made);
  box.current = made;

  const start = () => {
    const el = field.current;
    void store.start(box.current, el ? [el.selectionStart, el.selectionEnd] : undefined);
  };
  const toggle = useRef(start);
  toggle.current = start;
  useEffect(() => {
    if (!offered) return;
    const me: OnScreen = { key, element: () => field.current, toggle: () => toggle.current() };
    onScreen.add(me);
    const quiet = hearWindow(field.current?.ownerDocument.defaultView ?? window);
    return () => {
      onScreen.delete(me);
      quiet();
      // Off the screen: a thread's words go to its draft, all others go.
      if (keep) void store.finish(key);
      else store.cancel(key);
    };
  }, [offered, key]);

  // The text field shows again, with the words: the cursor goes behind them
  // before another key can come, unless the focus is elsewhere by now.
  const on = listening !== null;
  const wasOn = useRef(false);
  useLayoutEffect(() => {
    const el = field.current;
    const over = wasOn.current && !on;
    wasOn.current = on;
    if (!over || !el) return;
    const { activeElement, body } = el.ownerDocument;
    if (!activeElement || activeElement === body) el.focus();
    if (ended) el.setSelectionRange(ended.cursor, ended.cursor);
  }, [on]);
  const said = on ? 'Listening' : ended === undefined || problem ? '' : (ended?.words ?? 'Dictation cancelled');

  return {
    listening,
    button: offered && !on && (
      <button className="dictate" aria-label="Dictate" title="Dictate (⌘D)" onClick={start}>
        <MicrophoneIcon />
      </button>
    ),
    problem: problem && (
      <p className="problem" role="alert">
        {PROBLEMS[problem]}
      </p>
    ),
    status: offered && (
      <span className="unseen" role="status">
        {said}
      </span>
    ),
    endWith: (act) => void store.finish(key).then((dictated) => dictated && act(dictated)),
    type: (typed) => store.type(key, typed),
    stop: () => void store.finish(key),
  };
}

const PROBLEMS: Record<MicrophoneProblem, ReactNode> = {
  blocked: (
    <>
      Koda can’t use the microphone.{' '}
      <button className="link" onClick={() => void window.koda.microphoneSettings()}>
        Open System Settings
      </button>{' '}
      to turn it on.
    </>
  ),
  missing: 'No microphone found. Connect one, such as a headset, and try again.',
};

/** What the line under the box says while it listens. */
export const DictationHint = ({ running }: { running: boolean }) => (
  <span className="dictation-hint">
    {running ? 'Koda keeps working while you talk. ⌘D to stop dictating, Esc to cancel it.' : '⌘D to stop dictating, Esc to cancel. Audio stays on this Mac.'}
  </span>
);

/** The box while it listens: the words over a row with `add`, the level line, the square and Send. */
export function ListeningRow({
  dictate,
  shows,
  label,
  add,
  canSend,
  onSend,
  onQueue,
  onPasteFiles,
}: {
  dictate: PromptDictation;
  shows: Listening;
  label: string;
  add: ReactNode;
  /** There is something to send whatever is said: an attachment, a comment. */
  canSend: boolean;
  onSend(dictated: Dictated): void;
  /** ⌘↩: hold it for after the running turn; none, ⌘↩ sends. */
  onQueue?(dictated: Dictated): void;
  onPasteFiles(e: ClipboardEvent<HTMLElement>): void;
}) {
  const row = useRef<HTMLDivElement>(null);
  // It takes the keys from the text field it stands in for.
  useEffect(() => {
    if (!windowOpen()) row.current?.focus();
  }, []);
  const { before, after, settled, guess } = shows;
  const words = [settled, guess].filter(Boolean).join(' ');
  const send = () => dictate.endWith(onSend);
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const button = (e.target as Element).closest('button');
    // The "+" and its menu have their own keys, and Space presses a button.
    if (button && (!button.dataset.dictation || e.key === ' ')) return;
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      if (e.repeat) return;
      if (e.metaKey && onQueue) dictate.endWith(onQueue);
      else send();
    } else if (!e.metaKey && !e.ctrlKey && !e.altKey && (e.key.length === 1 || e.key === 'Enter')) {
      e.preventDefault();
      dictate.type(e.key === 'Enter' ? '\n' : e.key);
    }
  };
  return (
    <div
      className="dictating"
      ref={row}
      tabIndex={-1}
      role="group"
      aria-label={`${label}, dictating`}
      data-dictating
      data-prompt-box
      data-testid="dictating"
      onKeyDown={onKeyDown}
      onPaste={(e) => {
        if (e.clipboardData.files.length) return onPasteFiles(e);
        e.preventDefault();
        dictate.type(e.clipboardData.getData('text'));
      }}
    >
      <div className="dictated" data-testid="dictated" onClick={dictate.stop}>
        {before}
        {before && words && !/\s$/.test(before) && ' '}
        {words ? (
          <>
            {settled}
            {settled && guess && ' '}
            {guess && <span className="guess">{guess}</span>}
          </>
        ) : (
          !before && !after && <span className="guess">Listening…</span>
        )}
        {after && words && !/^\s/.test(after) && ' '}
        {after}
      </div>
      <div className="dictating-row">
        {add}
        <LevelLine />
        <button className="end-dictation" data-dictation aria-label="Stop dictation" title="Stop dictation (⌘D)" onClick={dictate.stop}>
          <span className="stop-square" aria-hidden />
        </button>
        <button className="send" data-dictation aria-label="Send" title="Send (Enter)" onClick={send} disabled={!words && !before.trim() && !after.trim() && !canSend}>
          <ReturnIcon />
        </button>
      </div>
    </div>
  );
}

/** How loud it was over the last seconds, a bar for each tenth of one. */
function LevelLine() {
  const store = dictation();
  const levels = useSyncExternalStore(store.subscribe, store.levels);
  return (
    <div className="levels" aria-hidden data-testid="levels">
      {Array.from({ length: LEVELS }, (_, i) => {
        // By ear, not by the number: speech is mostly quiet samples.
        const height = Math.round(2 + 13 * Math.min(1, Math.sqrt(levels[i] ?? 0) * 1.3));
        return <span key={i} className={height > 3 ? 'loud' : undefined} style={{ height }} />;
      })}
    </div>
  );
}
