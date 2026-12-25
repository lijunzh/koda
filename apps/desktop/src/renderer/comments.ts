// Comments on words of a reply or lines of a file: written beside them, kept
// with the session's prompt box (`drafts.ts`) until the next message, and
// sent with it, as Claude's desktop app sends them. The model gets each as
// the quoted words, then the comment:
//
//     src/dates.ts:9-10
//     > the lines
//
//     the comment
//
// The quoted words are Koda's or a file's, not the user's, so they go as a
// part of their own without `typed`, the mark of what the user wrote: a web
// address in a quote isn't one the user gave. The comment has the mark.
import type { UserInput } from '../protocol/types.gen';

export interface Comment {
  id: string;
  /** The reply it is on, by its item's id; or the file, by its path in the session's folder. */
  item?: string;
  path?: string;
  /** The file's lines, first and last. */
  lines?: [number, number];
  /** Where the words were in the reply's or the file's text, that text, and what was around it. */
  start: number;
  end: number;
  anchor: string;
  before: string;
  after: string;
  /** The words as the message quotes them. */
  quote: string;
  /** What the user wrote about them. */
  note: string;
}

/** What a comment is on, before anything is written. */
export type Selected = Omit<Comment, 'id' | 'note'>;

/** The comments a prompt box holds: those added, and the one being written. */
export interface Commented {
  comments: Comment[];
  /** The one whose box is open: a new one, or one of `comments` being edited. */
  commenting: Comment | null;
}

let next = 1;

/** The box with what is being written added, if it says anything; nothing is open after. */
export function added<T extends Commented>(box: T): T {
  const open = box.commenting;
  if (!open) return box;
  const note = open.note.trim();
  if (!note) return { ...box, commenting: null };
  const comment = { ...open, note };
  const known = box.comments.some((c) => c.id === open.id);
  const comments = known ? box.comments.map((c) => (c.id === open.id ? comment : c)) : [...box.comments, comment];
  return { ...box, comments, commenting: null };
}

/** The box with a comment on `on` open to write; one open before it is added first. */
export function startComment<T extends Commented>(box: T, on: Selected): T {
  return { ...added(box), commenting: { ...on, id: `c${next++}`, note: '' } };
}

/** The box with comment `id` open to edit; one open before it is added first. */
export function editComment<T extends Commented>(box: T, id: string): T {
  if (box.commenting?.id === id) return box;
  const now = added(box);
  return { ...now, commenting: now.comments.find((c) => c.id === id) ?? null };
}

/** The box without comment `id`. */
export function removeComment<T extends Commented>(box: T, id: string): T {
  return {
    ...box,
    comments: box.comments.filter((c) => c.id !== id),
    commenting: box.commenting?.id === id ? null : box.commenting,
  };
}

/** The box with its comments on the file at `path` where `moved` finds them now; the same box if none moved. */
export function followComments<T extends Commented>(
  box: T,
  path: string,
  moved: (c: Comment) => (Spot & Pick<Comment, 'lines'>) | null,
): T {
  const follow = (c: Comment): Comment => {
    const at = c.path === path ? moved(c) : null;
    const same = at && at.start === c.start && at.before === c.before && at.after === c.after && at.lines?.join() === c.lines?.join();
    return !at || same ? c : { ...c, ...at };
  };
  const comments = box.comments.map(follow);
  const commenting = box.commenting && follow(box.commenting);
  if (commenting === box.commenting && comments.every((c, i) => c === box.comments[i])) return box;
  return { ...box, comments, commenting };
}

/** The file and lines a comment is on, "src/dates.ts:9-10"; null for one on a reply. */
export function whereOf(c: Pick<Comment, 'path' | 'lines'>): string | null {
  if (!c.path || !c.lines) return null;
  const [from, to] = c.lines;
  return `${c.path}:${from}${to > from ? `-${to}` : ''}`;
}

/** What one comment quotes of a file at most: the model can read the rest at the path. */
const QUOTED_LINES = 60;
const QUOTED_CHARS = 4000;

/** What a comment on whole `lines` of a file quotes: the words `chosen` in them alone when the lines are very long. */
export function fileQuote(lines: string, chosen: string): string {
  let quote = lines.length > QUOTED_CHARS && chosen.length < lines.length ? chosen.trim() : lines;
  const all = quote.split('\n');
  if (all.length > QUOTED_LINES) quote = [...all.slice(0, QUOTED_LINES), '…'].join('\n');
  return quote.length > QUOTED_CHARS ? `${quote.slice(0, QUOTED_CHARS)}…` : quote;
}

function quoted(c: Comment): string {
  const where = whereOf(c);
  return [...(where ? [where] : []), ...c.quote.split('\n').map((line) => (line.trim() ? `> ${line}` : '>'))].join('\n');
}

/** The message's parts for `comments`: for each, the quote, then the comment. */
export function commentInput(comments: readonly Comment[]): UserInput[] {
  return comments.flatMap((c): UserInput[] => [
    { type: 'text', text: quoted(c) },
    { type: 'text', text: c.note, typed: true },
  ]);
}

/** What a queued or waiting message shows for its comments and its text. */
export function labelOf(comments: readonly Comment[], text: string): string {
  return [...comments.map((c) => c.note), text].filter((t) => t.trim()).join(' · ');
}

/** The line over a quote that says where it is from; Changes' comments can be on a removed line. */
const WHERE = /^\S.*:\d+(-\d+)?( \(removed line\))?$/;

/**
 * `text` as quotes, each with the line over it that says where it is from,
 * and what is written around them. A quote is lines that start with "> ", as
 * comments send them; a blank one is ">" alone. Joined by blank lines, the
 * pieces are `text` again, with one between a quote and what touched it.
 */
export function quotesIn(text: string): Array<{ quote: boolean; text: string }> {
  const lines = text.split('\n');
  const out: Array<{ quote: boolean; text: string }> = [];
  let own: string[] = [];
  const flush = (last: boolean) => {
    // The blank line beside a quote is the gap between the two.
    if (out.length && own[0] === '') own.shift();
    if (!last && own.at(-1) === '') own.pop();
    if (own.some((line) => line.trim()) || (last && !out.length)) out.push({ quote: false, text: own.join('\n') });
    own = [];
  };
  for (let i = 0; i < lines.length; ) {
    let end = i;
    while (end < lines.length && /^>( |$)/.test(lines[end])) end++;
    if (!lines.slice(i, end).some((line) => line.length > 1)) {
      // Not a quote, a ">" alone among them (the end of a tag, say).
      end = Math.max(end, i + 1);
      own.push(...lines.slice(i, end));
    } else {
      const where = WHERE.test(own.at(-1) ?? '') && !own.at(-2) ? [own.pop()!] : [];
      flush(false);
      out.push({ quote: true, text: [...where, ...lines.slice(i, end)].join('\n') });
    }
    i = end;
  }
  flush(true);
  return out;
}

/**
 * The parts for text from the prompt box. A quote in it, such as one a
 * rewound message brought back, goes without the mark of what the user
 * wrote, as it did the first time.
 */
export function promptParts(text: string): UserInput[] {
  if (!text) return [];
  return quotesIn(text).map((p): UserInput => (p.quote ? { type: 'text', text: p.text } : { type: 'text', text: p.text, typed: true }));
}

/** A quote's text as the conversation shows it, without the ">" of each line. */
export function shownQuote(text: string): string {
  return text.replace(/^> ?/gm, '');
}

/** How much of the text around a comment's words tells them from the same words elsewhere, on each side. */
const AROUND = 200;

/** Where words are in a text: the place, the words, and what is around them. */
export type Spot = Pick<Comment, 'start' | 'end' | 'anchor' | 'before' | 'after'>;

/** The words from `start` to `end` of `text`, as a comment remembers them. */
export function spotIn(text: string, start: number, end: number): Spot {
  return { start, end, anchor: text.slice(start, end), before: text.slice(Math.max(0, start - AROUND), start), after: text.slice(end, end + AROUND) };
}

/** How many characters around the words at `start` are as they were: what touches them counts first. */
function alike(text: string, start: number, c: Spot): number {
  const end = start + c.anchor.length;
  let before = 0;
  while (before < c.before.length && before < start && text[start - 1 - before] === c.before[c.before.length - 1 - before]) before++;
  let after = 0;
  while (after < c.after.length && text[end + after] === c.after[after]) after++;
  return before + after;
}

/**
 * Where a comment's words are in `text` now that it may have changed: of the
 * places with the same words, the one whose surroundings are most as they
 * were, and of those alike the nearest. Null when the words are gone, or
 * are in several places and none has half of what was around them.
 */
export function locate(text: string, c: Spot): { start: number; end: number } | null {
  if (!c.anchor) return null;
  let best = -1;
  let score = -1;
  let places = 0;
  for (let at = text.indexOf(c.anchor); at >= 0; at = text.indexOf(c.anchor, at + 1)) {
    places++;
    const same = alike(text, at, c);
    if (same > score || (same === score && Math.abs(at - c.start) < Math.abs(best - c.start))) {
      best = at;
      score = same;
    }
  }
  if (!places || (places > 1 && score * 2 < c.before.length + c.after.length)) return null;
  return { start: best, end: best + c.anchor.length };
}
