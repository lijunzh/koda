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
  /** Where the words were in the reply's or the file's text, and that text. */
  start: number;
  end: number;
  anchor: string;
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

/** The file and lines a comment is on, "src/dates.ts:9-10"; null for one on a reply. */
export function whereOf(c: Pick<Comment, 'path' | 'lines'>): string | null {
  if (!c.path || !c.lines) return null;
  const [from, to] = c.lines;
  return `${c.path}:${from}${to > from ? `-${to}` : ''}`;
}

/** Lines of a file one comment quotes at most: the model can read the rest at the path. */
const QUOTED_LINES = 60;

function quoted(c: Comment): string {
  const all = c.quote.split('\n');
  const lines = c.path && all.length > QUOTED_LINES ? [...all.slice(0, QUOTED_LINES), '…'] : all;
  const where = whereOf(c);
  return [...(where ? [where] : []), ...lines.map((line) => (line.trim() ? `> ${line}` : '>'))].join('\n');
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

/** Whether a paragraph is a quote: every line starts with ">", after its file and lines if it has them. */
function isQuote(paragraph: string): boolean {
  const lines = paragraph.split('\n');
  if (lines.length > 1 && WHERE.test(lines[0])) lines.shift();
  return lines.every((line) => line.startsWith('>'));
}

/** Paragraphs of `text`, those next to each other of one kind together; joined by a blank line, they are `text` again. */
export function quotesIn(text: string): Array<{ quote: boolean; text: string }> {
  const out: Array<{ quote: boolean; text: string }> = [];
  for (const paragraph of text.split('\n\n')) {
    const quote = isQuote(paragraph);
    const last = out.at(-1);
    if (last?.quote === quote) last.text += `\n\n${paragraph}`;
    else out.push({ quote, text: paragraph });
  }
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

/**
 * Where a comment's words are in `text` now: where they were, or the nearest
 * place that has the same words after the text changed; null if none has.
 */
export function locate(text: string, c: Pick<Comment, 'start' | 'end' | 'anchor'>): { start: number; end: number } | null {
  if (!c.anchor) return null;
  if (text.slice(c.start, c.end) === c.anchor) return { start: c.start, end: c.end };
  const before = text.lastIndexOf(c.anchor, c.start);
  const after = text.indexOf(c.anchor, c.start);
  const start = before < 0 ? after : after < 0 || c.start - before <= after - c.start ? before : after;
  return start < 0 ? null : { start, end: start + c.anchor.length };
}
