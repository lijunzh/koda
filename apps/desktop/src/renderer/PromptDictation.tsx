// The microphone in a prompt box, as Claude's desktop app has one: beside Send
// or Stop until it is pressed (or ⌘D), then a second row in the box with how
// loud it is, a gray square that ends the dictation, and Send. A running
// turn's own Stop steps aside meanwhile, so there is one square, and it never
// stops the turn. What is said is kept in `dictation.ts`.
import { type ClipboardEvent, type KeyboardEvent, type ReactNode, type RefObject, useEffect, useLayoutEffect, useRef, useSyncExternalStore } from 'react';
import { type Dictated, dictation, type DictationBox, type DictationProblem, LEVELS, gap, type Listening, placeIn, speechDownload, useDictationOffered } from './dictation';
import { announced, SpeechDownloadCard } from './SpeechDownloadCard';
import { useDownloadCard } from './speechDownload';
import type { HeardWith } from './microphone';
import { MicrophoneIcon, ReturnIcon } from './Icons';
import { windowOpen } from './useDialog';

/** The prompt boxes on screen that can be dictated in, for ⌘D. */
interface OnScreen {
  key: string;
  element(): HTMLElement | null;
  toggle(): void;
}
const onScreen = new Set<OnScreen>();
/** One came or went: once all have that do at once, the download's card may need another. */
const changedOnScreen = () =>
  queueMicrotask(() => {
    const seen = [...onScreen].filter(shows);
    const first = boxAt(document.activeElement);
    speechDownload().onScreen([...(first ? [first] : []), ...seen].map((box) => box.key));
  });
/** Its text field hides while it listens; what holds it, only with the whole box. */
const shows = (box: OnScreen) => box.element()?.parentElement?.checkVisibility() ?? false;

/**
 * The box ⌘D pressed at `target` is for: the one of the part of the window it
 * was pressed in (a side chat is its own), else the focused pane's.
 */
function boxAt(target: EventTarget | null): OnScreen | undefined {
  const scopeOf = (at: EventTarget | null) => (at && 'closest' in at ? (at as Element).closest('[data-request-scope]') : null);
  const inScope = (scope: Element | null) => (scope ? [...onScreen].find((box) => scopeOf(box.element()) === scope && shows(box)) : undefined);
  return inScope(scopeOf(target)) ?? inScope(document.querySelector('.pane.focused') ?? document.querySelector('.pane'));
}

const fieldTaken = (el: Element) =>
  (el as HTMLElement).isContentEditable || el.tagName === 'TEXTAREA' || (el.tagName === 'INPUT' && !['checkbox', 'radio', 'button'].includes((el as HTMLInputElement).type));

/** Something open over the page, which takes Esc before anything under it. */
const menuOpen = (doc: Document) => doc.querySelector('[role="menu"], [role="dialog"], .overlay') !== null;

/** Keys for the whole window, once for each window a box is in. */
const windows = new Map<Window, number>();
function onWindowKey(e: globalThis.KeyboardEvent) {
  const store = dictation();
  const active = store.active;
  if (e.key.toLowerCase() === 'd' && e.metaKey && !e.shiftKey && !e.altKey && !e.ctrlKey) {
    // Pressed while it listens, anywhere: it ends.
    const box = active === null && !windowOpen() ? boxAt(e.target) : undefined;
    if (active === null && !box) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.repeat) return;
    if (active !== null) void store.finish(active);
    else box!.toggle();
  } else if (e.key === 'Escape' && !e.isComposing && !menuOpen(document) && !menuOpen((e.target as Node | null)?.ownerDocument ?? document)) {
    // The box that listens, wherever the key was pressed; or the one it was
    // pressed in, if its last words are coming. Another box's words, on their
    // way to a thread that may not be on screen any more, aren't this key's,
    // nor are any when it was pressed in Find or a terminal.
    const el = e.target as Element | null;
    const inBox = el && 'closest' in el && (el.closest('[data-dictating]') || el === el.ownerDocument.body);
    const key = active ?? (inBox ? boxAt(el)?.key : undefined);
    if (key === undefined || !store.listening(key)) return;
    // Before a card's Esc and the turn's: this press ends the dictation and nothing else.
    e.preventDefault();
    e.stopPropagation();
    if (!e.repeat) store.cancel(key);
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

/**
 * A window of its own that a pane is popped out to (`paneWindow.ts`): going
 * there ends the dictation, since its keys and its text fields are the
 * window's, and what was said stays.
 */
export function useDictationEndsIn(view: Window): void {
  const offered = useDictationOffered();
  useEffect(() => {
    if (!offered) return;
    const store = dictation();
    const gone = () => store.active !== null && void store.finish(store.active);
    // Captured: the window's own focus and that of anything in it, and a
    // click or a key where the focus was already.
    const signs = ['focus', 'pointerdown', 'keydown'];
    for (const sign of signs) view.addEventListener(sign, gone, true);
    return () => {
      for (const sign of signs) view.removeEventListener(sign, gone, true);
    };
  }, [offered, view]);
}

export interface PromptDictation {
  /** The microphone's button, or nothing while dictation isn't offered. */
  button: ReactNode;
  /** What the box shows in place of its text, or null while it doesn't listen. */
  listening: Listening | null;
  /** Over the box: the download that the first use needs. */
  card: ReactNode;
  /** Said above the box: the microphone can't be used, or why it stopped by itself. */
  problem: ReactNode;
  /** For a screen reader. */
  status: ReactNode;
  /** End it, then do with the box's text what the key or button does, once. */
  endWith(act: (dictated: Dictated) => void, more?: () => void): void;
  type(typed: string): void;
  erase(): void;
  /** The box is typed in: what it says of the last dictation goes. */
  read(): void;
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
  const card = useDownloadCard(speechDownload(), key);
  const listening = useSyncExternalStore(store.subscribe, () => store.listening(key));
  const problem = useSyncExternalStore(store.subscribe, () => store.problem(key));
  const ended = useSyncExternalStore(store.subscribe, () => store.ended(key));
  const box = useRef(made);
  box.current = made;

  const start = () => {
    if (!speechDownload().wanted(key)) return;
    const el = field.current;
    void store.start(box.current, el ? [el.selectionStart, el.selectionEnd] : undefined);
  };
  const toggle = useRef(start);
  toggle.current = start;
  useEffect(() => {
    if (!offered) return;
    const me: OnScreen = { key, element: () => field.current, toggle: () => toggle.current() };
    onScreen.add(me);
    changedOnScreen();
    const quiet = hearWindow(field.current?.ownerDocument.defaultView ?? window);
    return () => {
      onScreen.delete(me);
      changedOnScreen();
      quiet();
      store.leave(key, keep);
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
  const said = card ? announced(card) : on ? 'Listening' : ended === undefined || problem ? '' : (ended?.words ?? 'Dictation cancelled');

  return {
    listening,
    button: offered && !on && (
      <button className="dictate" aria-label="Dictate" title="Dictate (⌘D)" onClick={start}>
        <MicrophoneIcon />
      </button>
    ),
    card: card && <SpeechDownloadCard card={card} store={speechDownload()} onPressed={() => field.current?.focus()} />,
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
    endWith: (act, more) => store.finishWith(key, act, more),
    type: (typed) => store.type(key, typed),
    erase: () => store.erase(key),
    read: () => store.read(key),
    stop: () => void store.finish(key),
  };
}

const PROBLEMS: Record<DictationProblem, ReactNode> = {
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
  nothingHeard: "Didn't hear any words.",
  silence: 'Dictation stopped after a minute without words.',
  limit: 'Dictation stopped at its 10-minute limit.',
  failed: 'Dictation stopped working. Your words so far are kept.',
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
  text,
  label,
  add,
  canSend,
  onSend,
  onQueue,
  onMore,
  onPasteFiles,
}: {
  dictate: PromptDictation;
  shows: Listening;
  /** The box's text by now. */
  text: string;
  label: string;
  add: ReactNode;
  /** There is something to send whatever is said: an attachment, a comment. */
  canSend: boolean;
  onSend(dictated: Dictated): void;
  /** ⌘↩: hold it for after the running turn; none, ⌘↩ sends. */
  onQueue?(dictated: Dictated): void;
  /** What was typed after that is in the box now. */
  onMore?(): void;
  onPasteFiles(e: ClipboardEvent<HTMLElement>): void;
}) {
  const row = useRef<HTMLDivElement>(null);
  // It takes the keys from the text field it stands in for.
  useEffect(() => {
    if (!windowOpen()) row.current?.focus();
  }, []);
  // Out of sight, as the side chat is when its panel is hidden: nobody could
  // see that it listens, so it ends, and the words stay.
  const stop = useRef(dictate.stop);
  stop.current = dictate.stop;
  useEffect(() => {
    const el = row.current;
    if (!el) return;
    const seen = new ResizeObserver(() => el.checkVisibility() || stop.current());
    seen.observe(el);
    return () => seen.disconnect();
  }, []);
  const { settled, guess, microphone } = shows;
  const [from, to] = placeIn(text, shows);
  const [before, after] = [text.slice(0, from), text.slice(to)];
  const words = [settled, guess].filter(Boolean).join(' ');
  // The newest words stay in sight.
  const shown = useRef<HTMLDivElement>(null);
  const newest = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const [el, end] = [shown.current, newest.current];
    if (el && end) el.scrollTop += end.getBoundingClientRect().bottom - el.getBoundingClientRect().bottom + 5;
  }, [words, before]);
  const send = () => dictate.endWith(onSend, onMore);
  /** A click leaves the focus on its button; keys typed until the last words come are the box's. */
  const pressed = (act: () => void) => () => {
    row.current?.focus();
    act();
  };
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    // They press the button that has the focus; the "+" menu has its own keys.
    if ((e.target as Element).closest('[role="menu"]') || ((e.target as Element).closest('button') && ['Enter', ' '].includes(e.key))) return;
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      if (e.repeat) return;
      if (e.metaKey && onQueue) dictate.endWith(onQueue, onMore);
      else send();
      // Option types too: `@` on some keyboards.
    } else if (!e.metaKey && !e.ctrlKey && (e.key.length === 1 || e.key === 'Enter')) {
      e.preventDefault();
      dictate.type(e.key === 'Enter' ? '\n' : e.key);
    } else if (e.key === 'Backspace' && !e.metaKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      dictate.erase();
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
      <div className="dictated" data-testid="dictated" ref={shown} onClick={dictate.stop}>
        {before}
        {gap(before, words)}
        {words ? (
          <>
            {settled}
            {settled && guess && ' '}
            {guess && <span className="guess">{guess}</span>}
          </>
        ) : (
          !before && !after && <span className="guess">Listening…</span>
        )}
        <span ref={newest} />
        {words && gap(words, after)}
        {after}
      </div>
      <div className="dictating-row">
        {add}
        <span className="microphone-name" title={microphone && withName(microphone)}>
          {microphone && withName(microphone)}
        </span>
        <LevelLine />
        <button className="end-dictation" aria-label="Stop dictation" title="Stop dictation (⌘D)" onClick={pressed(dictate.stop)}>
          <span className="stop-square" aria-hidden />
        </button>
        <button className="send" aria-label="Send" title="Send (Enter)" onClick={pressed(send)} disabled={!words && !before.trim() && !after.trim() && !canSend}>
          <ReturnIcon />
        </button>
      </div>
    </div>
  );
}

/** What it is heard with; and that the one the user chose isn't there. */
const withName = ({ name, missing }: HeardWith) => (missing ? `${missing} not found. Using ${name}.` : name);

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
