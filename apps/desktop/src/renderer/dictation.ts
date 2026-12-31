// Dictating a prompt: the words said show in the prompt box as they come and
// stay there, unsent, when it ends. One box listens at a time; starting in
// another ends the first, whose words go to its own box. The microphone is
// this page's (`microphone.ts`), the recognizer the main process's
// (`main/dictation.ts`).
//
// Like a thread's draft (`drafts.ts`) it is kept here and not in a component:
// the words belong to the box they were said in, by its thread's id, also
// when another thread is on screen by the time the last ones come.
import { useSyncExternalStore } from 'react';
import type { DictationResponse } from '../protocol/types.gen';
import type { DictationAbout, DictationEvent, MicrophoneAccess } from '../main/dictation';
import { draftOf, editDraft, onDropped } from './drafts';
import { type HeardWith, type Microphone, type MicrophoneHeard, type MicrophoneProblem, microphoneProblem, openMicrophone } from './microphone';
import { loadPrefs } from './prefs';
import { SpeechDownload } from './speechDownload';

/** A prompt box to dictate in: its text, read and changed as it is by then. */
export interface DictationBox {
  /** The thread's id, or another name of its own. */
  key: string;
  /** What is spoken about, whose names the recognizer spells right. */
  about?: DictationAbout;
  read(key: string): string;
  /** `said` was dictated: it is in `text`. */
  write(key: string, text: string, said: string): void;
}

/** What a prompt box shows of its dictation. */
export interface Listening {
  /** The box's text as it began, and what of it was selected: the words go there. */
  text: string;
  at: readonly [number, number];
  /** The words so far: those that stay, and those that may still change. */
  settled: string;
  guess: string;
  /** Everything was said; the final text is on its way. */
  finishing: boolean;
  /** What it is heard with, once that is open. */
  microphone?: HeardWith;
}

/**
 * What the box says above itself: why the microphone gave nothing, or why a
 * dictation stopped by itself. The words so far stay, unsent.
 */
export type DictationProblem = MicrophoneProblem | 'nothingHeard' | 'silence' | 'limit' | 'failed';

/** A dictation that ended with its words in the box. */
export interface Dictated {
  /** The words alone. */
  words: string;
  /** The box's whole text. */
  text: string;
  /** Where the cursor goes: after the words. */
  cursor: number;
  /** Whether these are the words that showed when it was ended, but for capitals and the punctuation of a sentence. */
  shown: boolean;
}

/** As Claude Code's: it ends by itself after a minute without a word, or ten in all. */
const SILENCE_MS = 60_000;
const LONGEST_MS = 10 * 60_000;
/** How many bars the level line has. */
export const LEVELS = 44;
const QUIET: readonly number[] = Array.from({ length: LEVELS }, () => 0);

/** What dictation needs of the page and the main process. */
export interface DictationDeps {
  open(heard: MicrophoneHeard): Promise<Microphone>;
  start(id: number, about: DictationAbout): Promise<MicrophoneAccess>;
  audio(id: number, pcm: ArrayBuffer): void;
  finish(id: number): Promise<void>;
  cancel(id: number): Promise<void>;
  now(): number;
}

/** One dictation, from the click to its words in the box. */
interface Session {
  id: number;
  box: DictationBox;
  key: string;
  shows: Listening;
  microphone: Microphone | null;
  startedAt: number;
  /** When a word last came. */
  wordAt: number;
  /** The words shown when it was ended. */
  shownAtEnd: string;
  /** What was typed after it was ended, which goes behind the words, less the last `erased` characters of theirs. */
  typed: string;
  erased: number;
  /** Its text goes somewhere (`finishWith`): what is typed from then on is for after that. */
  claimed: boolean;
  next: string;
  over: boolean;
  result: Promise<Dictated | null>;
  resolve(result: Dictated | null): void;
}

/** Where the words go in a box whose text is `text` by now: at its end, if that changed meanwhile. */
export const placeIn = (text: string, shows: Listening): readonly [number, number] => (text === shows.text ? shows.at : [text.length, text.length]);

/** What goes between `left` and `right`: a space, where words need one. */
export function gap(left: string, right: string): '' | ' ' {
  // Behind an opening bracket or quote, or before a closing one or a sentence's punctuation, they don't.
  const opened = /[\s([{]$|(?:^|\s)["'`]$/.test(left);
  const closes = /^(?:[\s,;:!?)\]}]|\.(?:\s|$)|["'`](?:\W|$))/.test(right);
  return left && right && !opened && !closes ? ' ' : '';
}
const joined = (left: string, right: string) => left + gap(left, right) + right;

/** What was put into `text` to make it `now`, wherever that was. */
export function added(text: string, now: string): string {
  const most = Math.min(text.length, now.length);
  let start = 0;
  while (start < most && text[start] === now[start]) start += 1;
  let end = 0;
  while (end < most - start && text[text.length - 1 - end] === now[now.length - 1 - end]) end += 1;
  return now.slice(start, now.length - end);
}

/** `text` without its last `count` characters, as a reader counts them. */
function shortened(text: string, count: number): string {
  if (!count) return text;
  const characters = Array.from(new Intl.Segmenter().segment(text), (one) => one.segment);
  return characters.slice(0, -count).join('');
}

/**
 * What `text` says, whatever its capitals and the punctuation at the ends of
 * its words: that comes with the final text. A sign within a word, before it
 * or by itself counts, since it can make an address (`https://`), pick a skill
 * (`$`) or be a path (`..`).
 */
const saidBy = (text: string) =>
  text
    .toLowerCase()
    .replace(/[‘’]/g, "'")
    .replace(/(?<=[\p{L}\p{N}'"`)\]])[.,;:!?…]+(?=\s|$)/gu, '')
    .replace(/\s+/g, ' ')
    .trim();

export class DictationStore {
  /** The dictations not over yet, by box: the one that listens, and any whose last words are coming. */
  private readonly sessions = new Map<string, Session>();
  private readonly problems = new Map<string, DictationProblem>();
  private readonly watchers = new Set<() => void>();
  private heard: readonly number[] = QUIET;
  /** The one that was over last, and how. */
  private last: { key: string; result: Dictated | null } | null = null;
  private nextId = 1;
  private timer: ReturnType<typeof setInterval> | undefined;

  constructor(private readonly deps: DictationDeps) {}

  subscribe = (watcher: () => void): (() => void) => {
    this.watchers.add(watcher);
    return () => this.watchers.delete(watcher);
  };

  /** What box `key` shows of a dictation in it: the same object until it changes. */
  listening(key: string): Listening | null {
    return this.sessions.get(key)?.shows ?? null;
  }

  /** What box `key` has to say of its last dictation. */
  problem(key: string): DictationProblem | null {
    return this.problems.get(key) ?? null;
  }

  /** Box `key` is typed in: it was read. */
  read(key: string): void {
    if (this.problems.delete(key)) this.changed();
  }

  /** How the last dictation in box `key` ended, null for one cancelled; undefined once another began. */
  ended(key: string): Dictated | null | undefined {
    return this.last?.key === key ? this.last.result : undefined;
  }

  /** How loud the last moments were (0 to 1), the newest last. */
  levels = (): readonly number[] => this.heard;

  /** The box that listens now, not one whose last words are only coming. */
  get active(): string | null {
    return [...this.sessions.values()].find((s) => !s.shows.finishing)?.key ?? null;
  }

  /**
   * Listen in `box`, for words that replace what is selected in it (`at`).
   * Resolves as `finish` does, however it ends.
   */
  start(box: DictationBox, at?: [number, number]): Promise<Dictated | null> {
    const { key } = box;
    const going = this.sessions.get(key);
    if (going) return going.result;
    for (const other of this.sessions.keys()) void this.finish(other);
    const text = box.read(key);
    const now = this.deps.now();
    let resolve!: (result: Dictated | null) => void;
    const result = new Promise<Dictated | null>((r) => (resolve = r));
    const session: Session = {
      id: this.nextId++,
      box,
      key,
      shows: { text, at: at ?? [text.length, text.length], settled: '', guess: '', finishing: false },
      microphone: null,
      startedAt: now,
      wordAt: now,
      shownAtEnd: '',
      typed: '',
      erased: 0,
      claimed: false,
      next: '',
      over: false,
      result,
      resolve,
    };
    this.sessions.set(key, session);
    // It may work now: said again if it doesn't.
    this.problems.clear();
    this.last = null;
    this.heard = QUIET;
    this.timer ??= setInterval(() => this.checkLimits(), 1000);
    this.changed();
    void this.listen(session);
    return result;
  }

  private async listen(session: Session): Promise<void> {
    let problem: DictationProblem | null = null;
    try {
      if ((await this.deps.start(session.id, session.box.about ?? { folder: null, projectId: null })) === 'blocked') problem = 'blocked';
      else if (!session.over) {
        const microphone = await this.deps.open({
          sound: (pcm, peak) => {
            if (session.over) return;
            this.deps.audio(session.id, pcm);
            if (session.shows.finishing) return;
            this.heard = [...this.heard.slice(1), peak];
            this.changed();
          },
          lost: () => void this.finish(session.key),
        });
        // Ended while the microphone opened: nothing was said.
        if (session.over) return void microphone.close();
        session.microphone = microphone;
        const { name, missing } = microphone;
        this.show(session, { microphone: { name, missing } });
        return;
      }
    } catch (e) {
      problem = microphoneProblem(e) ?? 'failed';
    }
    if (session.over) return;
    if (problem) this.problems.set(session.key, problem);
    this.end(session, null);
    void this.deps.cancel(session.id);
  }

  /**
   * Everything was said in box `key`: resolves once the words are in the box,
   * or with null when there was nothing to end or it was cancelled meanwhile.
   */
  finish(key: string): Promise<Dictated | null> {
    const session = this.sessions.get(key);
    if (!session) return Promise.resolve(null);
    if (!session.shows.finishing) {
      session.shownAtEnd = `${session.shows.settled} ${session.shows.guess}`;
      this.show(session, { finishing: true });
      if (session.microphone) {
        void session.microphone.close().then(() => {
          if (!session.over) void this.deps.finish(session.id);
        });
      } else {
        // Not listening yet: nothing was said.
        this.put(session, '');
        void this.deps.cancel(session.id);
      }
    }
    return session.result;
  }

  /**
   * As `finish`, then `act` with the box's text, such as sending it: once,
   * however often it is asked for while the last words are coming. What was
   * typed meanwhile goes in the box after that, and then `more` is called.
   * When the recognizer failed it only says so: more may have been said than
   * the words that came.
   */
  finishWith(key: string, act: (dictated: Dictated) => void, more: () => void = () => {}): void {
    const session = this.sessions.get(key);
    if (!session || session.claimed) return;
    session.claimed = true;
    void this.finish(key).then((dictated) => {
      if (!dictated) return;
      if (this.problems.get(session.key) !== 'failed') act(dictated);
      if (!session.next) return;
      session.box.write(session.key, joined(session.box.read(session.key), session.next), '');
      more();
    });
  }

  /**
   * Box `key` goes from the screen. With `keep` its words still come to it;
   * without, they go too, unless its text was already sent on its way.
   */
  leave(key: string, keep: boolean): void {
    if (keep || this.sessions.get(key)?.claimed) void this.finish(key);
    else this.cancel(key);
  }

  /** Drop what was said in box `key`: its text is as it was. */
  cancel(key: string): void {
    const session = this.sessions.get(key);
    if (!session) return;
    this.problems.delete(key);
    this.end(session, null);
    void this.deps.cancel(session.id);
  }

  /** `typed` in the box while it listens: that ends it, and goes behind the words. */
  type(key: string, typed: string): void {
    const session = this.sessions.get(key);
    if (!session) return;
    if (session.claimed) session.next += typed;
    else session.typed += typed;
    void this.finish(key);
  }

  /** Backspace, as `type`: it takes back what was typed last, or else the end of the words to come. */
  erase(key: string): void {
    const session = this.sessions.get(key);
    if (!session) return;
    if (session.claimed) session.next = shortened(session.next, 1);
    else if (session.typed) session.typed = shortened(session.typed, 1);
    else session.erased += 1;
    void this.finish(key);
  }

  /** Box `from` is `to` now, as a side chat's once its fork exists. */
  rename(from: string, to: string): void {
    const session = this.sessions.get(from);
    if (!session) return;
    this.sessions.delete(from);
    session.key = to;
    this.sessions.set(to, session);
    const problem = this.problems.get(from);
    if (problem && this.problems.delete(from)) this.problems.set(to, problem);
    this.changed();
  }

  /** What the recognizer said. */
  hear(event: DictationEvent): void {
    const session = [...this.sessions.values()].find((s) => s.id === event.id);
    if (!session) return;
    if (event.type === 'final') {
      // Ended by what was typed, it was no mistake.
      const sent = session.claimed && session.box.read(session.key).trim();
      if (!event.text.trim() && !session.typed && !session.erased && !sent && !this.problems.has(session.key)) this.problems.set(session.key, 'nothingHeard');
      return this.put(session, event.text);
    }
    if (event.type === 'error') {
      this.problems.set(session.key, 'failed');
      return this.put(session, `${session.shows.settled} ${session.shows.guess}`);
    }
    const { settled, guess } = event;
    if (saidBy(`${settled} ${guess}`) !== saidBy(`${session.shows.settled} ${session.shows.guess}`)) session.wordAt = this.deps.now();
    this.show(session, { settled, guess });
  }

  /** The words are final: they go in the box, where they were said if its text is as it was, else at its end. */
  private put(session: Session, said: string): void {
    const { box, key, typed, erased } = session;
    const words = said.trim();
    const now = box.read(key);
    const [from, to] = placeIn(now, session.shows);
    const shown = saidBy(words) === saidBy(session.shownAtEnd);
    if (!words && !typed && !erased) return this.end(session, { words, text: now, cursor: from, shown });
    // The first Backspace on a selection only takes that away, as it does in a text field.
    const more = !words && from !== to ? erased - 1 : erased;
    let head = shortened(joined(now.slice(0, from), words), Math.max(0, more));
    if (typed) head = words && !erased ? joined(head, typed) : head + typed;
    const text = words ? joined(head, now.slice(to)) : head + now.slice(to);
    box.write(key, text, words);
    // Sent, what is typed next isn't part of it, so it goes behind it all.
    this.end(session, { words, text, cursor: session.claimed ? text.length : head.length, shown });
  }

  private end(session: Session, result: Dictated | null): void {
    session.over = true;
    this.sessions.delete(session.key);
    this.last = { key: session.key, result };
    if (!this.sessions.size) {
      clearInterval(this.timer);
      this.timer = undefined;
    }
    // Closed by `finish` already, if that ended it.
    if (!session.shows.finishing) void session.microphone?.close();
    this.changed();
    session.resolve(result);
  }

  private checkLimits(): void {
    const now = this.deps.now();
    for (const { key, shows, startedAt, wordAt } of this.sessions.values()) {
      const problem = now - startedAt >= LONGEST_MS ? 'limit' : now - wordAt >= SILENCE_MS ? 'silence' : null;
      if (!problem || shows.finishing) continue;
      this.problems.set(key, problem);
      void this.finish(key);
    }
  }

  private show(session: Session, change: Partial<Listening>): void {
    session.shows = { ...session.shows, ...change };
    this.changed();
  }

  private changed(): void {
    for (const watcher of this.watchers) watcher();
  }
}

/** A thread's prompt box: its draft, whichever thread is on screen. */
export const draftBox = (key: string, about?: DictationAbout): DictationBox => ({
  key,
  about,
  read: (now) => draftOf(now).text,
  write: (now, text, said) => editDraft(now, (d) => ({ ...d, text, dictated: said ? [...d.dictated, said] : d.dictated })),
});

let store: DictationStore | undefined;

/** The window's one store. */
export function dictation(): DictationStore {
  if (!store) {
    const koda = window.koda;
    const made = new DictationStore({
      open: (heard) => openMicrophone(heard, loadPrefs(window.localStorage).microphone),
      start: koda.dictationStart,
      audio: koda.dictationAudio,
      finish: koda.dictationFinish,
      cancel: koda.dictationCancel,
      now: Date.now,
    });
    koda.onDictation((event) => made.hear(event));
    koda.onOutOfSight(() => void (made.active !== null && made.finish(made.active)));
    onDropped((key) => made.cancel(key));
    store = made;
  }
  return store;
}

/** Prompt box `from` is `to` now: what is being said goes on in it. */
export function renameDictation(from: string, to: string): void {
  store?.rename(from, to);
  download?.rename(from, to);
}

let download: SpeechDownload | undefined;

/** The window's one download of the model for speech recognition. */
export function speechDownload(): SpeechDownload {
  download ??= new SpeechDownload({
    model: () => state?.model ?? null,
    download: window.koda.dictationDownload,
    cancel: window.koda.dictationCancelDownload,
  });
  return download;
}

let state: DictationResponse | null = null;
let asked = false;
const waiting = new Set<() => void>();
const stateIs = (now: DictationResponse | null) => {
  state = now;
  download?.changed();
  for (const watcher of waiting) watcher();
};

/** Whether speech can be turned into text here, and its model: null before the server has said so. */
export function useDictationState(): DictationResponse | null {
  return useSyncExternalStore(
    (watcher) => {
      waiting.add(watcher);
      if (!asked) {
        asked = true;
        window.koda.onDictationState(stateIs);
        void window.koda.dictationState().then((now) => state ?? stateIs(now));
      }
      return () => waiting.delete(watcher);
    },
    () => state,
  );
}

/** Whether the prompt boxes have a microphone. */
export const useDictationOffered = (): boolean => useDictationState()?.supported === true;
