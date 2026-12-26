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
import { followLines, type LineRange } from './fileLines';
import { pasteEnd, pasteStart } from './pasted';

/** Words of a reply, by its item's id. */
export interface Words {
  item: string;
  /** Where they were in the reply's text, and that text. */
  start: number;
  end: number;
  anchor: string;
  /** The words as the message quotes them. */
  quote: string;
}

/** Lines of a file, by its path in the session's folder. */
export interface FileLines {
  path: string;
  /** The file's text as they were selected, and which they were, first and last. */
  before: string;
  lines: LineRange;
  /** Which they are now; null when the file has changed them. */
  now: LineRange | null;
  quote: string;
}

/** What a comment is on, before anything is written. */
export type Selected = Words | FileLines;

export type Comment = Selected & {
  id: string;
  /** What the user wrote about it. */
  note: string;
};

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

/** `comment` with the lines it is on in its file's text `now`; the same one if they haven't moved. */
export function follow(comment: Comment, now: string): Comment {
  if (!('path' in comment)) return comment;
  const at = followLines(comment.before, now, comment.lines);
  return at?.[0] === comment.now?.[0] ? comment : { ...comment, now: at };
}

/** The box with its comments on the file at `path` following its text; the same box if none moved. */
export function followAll<T extends Commented>(box: T, path: string, now: string): T {
  const on = (c: Comment) => ('path' in c && c.path === path ? follow(c, now) : c);
  const comments = box.comments.map(on);
  const commenting = box.commenting && on(box.commenting);
  if (commenting === box.commenting && comments.every((c, i) => c === box.comments[i])) return box;
  return { ...box, comments, commenting };
}

/** `comments` as they are to be sent now: on the lines `read` finds in each file, which may have changed since. */
export async function placed(comments: readonly Comment[], read: (path: string) => Promise<string>): Promise<Comment[]> {
  const texts = new Map<string, Promise<string | null>>();
  return Promise.all(
    comments.map(async (c) => {
      if (!('path' in c)) return c;
      if (!texts.has(c.path)) texts.set(c.path, read(c.path).catch(() => null));
      const now = await texts.get(c.path)!;
      return now === null ? { ...c, now: null } : follow(c, now);
    }),
  );
}

/** What says that a file changed the lines a comment is on. */
const CHANGED = ' (changed since)';

/** The file and lines a comment is on, "src/dates.ts:9-10"; null for one on a reply. */
export function whereOf(c: Selected): string | null {
  if (!('path' in c)) return null;
  const [from, to] = c.now ?? c.lines;
  return `${c.path}:${from}${to > from ? `-${to}` : ''}${c.now ? '' : CHANGED}`;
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
    ...promptParts(c.note),
  ]);
}

/** What a queued or waiting message shows for its comments and its text. */
export function labelOf(comments: readonly Comment[], text: string): string {
  return [...comments.map((c) => c.note), text].filter((t) => t.trim()).join(' · ');
}

/** The line over a quote that says where it is from; Changes' comments can be on a removed line. */
const WHERE = /^(\S.*):\d+(-\d+)?( \((removed line|changed since)\))?$/;

/** Whether `line` is a file and its lines, and not words of the user's that end alike ("at 10:30", a web address). */
function isWhere(line: string): boolean {
  const path = WHERE.exec(line)?.[1];
  // A path with a space in it has an extension, or a folder before its last name.
  return path !== undefined && !path.includes('://') && (!/\s/.test(path) || /\.\w+$|\/[^/\s]+$/.test(path));
}

/**
 * `text` as quotes, each with the line over it that says where it is from,
 * and what is written around them. A quote is lines that start with "> ", as
 * comments send them; a blank one is ">" alone. Joined by blank lines, the
 * pieces are `text` again, with one between a quote and what touched it.
 * A paste that the terminal marked stays whole, with the line it starts on:
 * cut at a ">" of its own, the rest would lose the mark and pass for typed.
 */
export function quotesIn(text: string): Array<{ quote: boolean; text: string }> {
  const lines = text.split('\n');
  const starts: number[] = [];
  let length = 0;
  for (const line of lines) {
    starts.push(length);
    length += line.length + 1;
  }
  /** The line after `i` and after every paste that starts on it, or where one of those ends. */
  const past = (i: number, quote: boolean): number => {
    let from = starts[i];
    for (;;) {
      const start = pasteStart(text, from, starts[i] + lines[i].length);
      if (start < 0) return i + 1;
      // Without an end, a mark in a quoted line is part of what is quoted.
      const end = pasteEnd(text, start) ?? (quote ? null : text.length);
      if (end === null) return i + 1;
      while (i + 1 < lines.length && starts[i + 1] < end) i++;
      from = end;
    }
  };
  const out: Array<{ quote: boolean; text: string }> = [];
  let own: string[] = [];
  let afterPaste = false;
  const flush = (last: boolean) => {
    // The blank line beside a quote is the gap between the two.
    if (out.length && own[0] === '') own.shift();
    if (!last && own.at(-1) === '') own.pop();
    if (own.some((line) => line.trim()) || (last && !out.length)) out.push({ quote: false, text: own.join('\n') });
    own = [];
  };
  for (let i = 0; i < lines.length; ) {
    let end = i;
    while (end < lines.length && /^>( |$)/.test(lines[end])) end = past(end, true);
    if (!lines.slice(i, end).some((line) => line.length > 1)) {
      // Not a quote, a ">" alone among them (the end of a tag, say).
      if (end === i) end = past(i, false);
      own.push(...lines.slice(i, end));
      afterPaste = end > i + 1 && lines[i] !== '>';
    } else {
      const over = own.at(-1) ?? '';
      const where = !afterPaste && isWhere(over) && !own.at(-2) ? [own.pop()!] : [];
      flush(false);
      out.push({ quote: true, text: [...where, ...lines.slice(i, end)].join('\n') });
      afterPaste = false;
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

/** The text of a message with these `parts`, as the model gets it and the server names a session by it. */
export function textIn(parts: ReadonlyArray<{ type: string; text?: string }>): string {
  return parts.flatMap((p) => (p.type === 'text' && p.text ? [p.text] : [])).join('\n\n');
}

/** A quote's text as the conversation shows it, without the ">" of each line. */
export function shownQuote(text: string): string {
  return text.replace(/^> ?/gm, '');
}

/**
 * Where a comment's words are in the reply's `text` now: where they were, or
 * the nearest place that has them once a reply that was still being written
 * has gone on; null if none has.
 */
export function locate(text: string, c: Pick<Words, 'start' | 'end' | 'anchor'>): { start: number; end: number } | null {
  if (!c.anchor) return null;
  if (text.slice(c.start, c.end) === c.anchor) return { start: c.start, end: c.end };
  const before = text.lastIndexOf(c.anchor, c.start);
  const after = text.indexOf(c.anchor, c.start);
  const start = before < 0 ? after : after < 0 || c.start - before <= after - c.start ? before : after;
  return start < 0 ? null : { start, end: start + c.anchor.length };
}
