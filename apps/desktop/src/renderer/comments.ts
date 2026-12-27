// Comments on words of a reply or lines of a file: written beside them, kept
// with the thread's prompt box (`drafts.ts`) until the next message, and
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

/** Lines of a file, by its path in the thread's folder. */
export interface FileLines {
  path: string;
  /** The file's text as they were selected, and which they were, first and last. */
  before: string;
  lines: LineRange;
  /** Which they are now; null when the file has changed them. */
  now: LineRange | null;
  quote: string;
  /** The start of the last line, which a long quote leaves out: with it `follow` finds the end where `before` isn't stored. */
  last?: string;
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
  return { ...added(box), commenting: { ...on, id: crypto.randomUUID(), note: '' } };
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

/**
 * Comments as they are stored for the app's next start: without the text of the
 * files they are on, which can be long and private. `follow` then goes by the quote.
 */
export function withoutFiles<C extends Comment | null>(comment: C): C {
  if (!comment || !('path' in comment)) return comment;
  const last = comment.before ? comment.before.split('\n')[comment.lines[1] - 1]?.slice(0, LAST_CHARS) : comment.last;
  return { ...comment, before: '', lines: comment.now ?? comment.lines, last };
}

/** How much of the last line is stored. */
const LAST_CHARS = 200;

/** Whether `fileQuote` cut `quote`; else a `…` it ends in is the file's. */
function wasCut(quote: string): boolean {
  if (!quote.endsWith('…')) return false;
  return quote.length === QUOTED_CHARS + 1 || (quote.endsWith('\n…') && quote.split('\n').length === QUOTED_LINES + 1);
}

/** The only place where the text `now` has the lines quoted, a cut one's last by its start; better none than a wrong one. */
function linesOf({ quote, last: end, lines: [from, to] }: FileLines, now: string): LineRange | null {
  const text = now.split('\n');
  const cut = wasCut(quote);
  const quoted = (cut ? quote.slice(0, -1) : quote).split('\n');
  const last = quoted.length - 1;
  const same = (line: string, there: string | undefined, n: number) => (cut && n === last ? !!there?.startsWith(line) : there === line);
  const at = text.flatMap((_, i) => (quoted.every((line, n) => same(line, text[i + n], n)) ? [i + 1] : []));
  if (at.length !== 1) return null;
  const lastLine = at[0] + to - from;
  // The lines that a cut quote leaves out may have changed: the last one is where it was, or there is no telling.
  if (cut && text[lastLine - 1]?.slice(0, LAST_CHARS) !== (end ?? text[lastLine - 1])) return null;
  return lastLine <= text.length ? [at[0], lastLine] : null;
}

/** `comment` with the lines it is on in its file's text `now`; the same one if they haven't moved. */
export function follow(comment: Comment, now: string): Comment {
  if (!('path' in comment)) return comment;
  const at = comment.before ? followLines(comment.before, now, comment.lines) : linesOf(comment, now);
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
      const over = own.at(-1) ?? '';
      const where = isWhere(over) && !own.at(-2) ? [own.pop()!] : [];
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
 * rewound message brought back, is told apart by the server, for every client
 * (`koda-server/src/thread/passed_on.rs`).
 */
export function promptParts(text: string): UserInput[] {
  return text ? [{ type: 'text', text, typed: true }] : [];
}

/**
 * `parts` with their text not marked as typed: dictated words that were sent
 * before anyone saw them as they are. In Auto, Koda then asks before it opens
 * a web address in them, and they allow no command that needs the user's word.
 */
export function unseen(parts: UserInput[]): UserInput[] {
  return parts.map((part) => (part.type === 'text' ? { type: 'text', text: part.text } : part));
}

/** The text of a message with these `parts`, as the model gets it and the server names a thread by it. */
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
