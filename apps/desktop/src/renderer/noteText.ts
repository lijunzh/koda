// What Obsidian adds to Markdown, for the Files pane's Preview (`NoteView.tsx`):
// the properties at a note's top, `[[links]]` between notes, callouts,
// highlights and comments. The text is parsed as Markdown, with the last two
// (`noteSyntax.ts`); `remarkNote` then finds the others in the parsed tree,
// so what stands in code stays as written.
import type { NoteNames, Vault } from '../main/files';
import { MARKDOWN } from '../openedFiles';
import { NoteLines, noteSyntax, noteTree } from './noteSyntax';

// --- Properties -----------------------------------------------------------

export interface NoteParts {
  /** The properties at the top, in order; lists joined by commas. */
  properties: Array<[string, string]>;
  /** The text without them. */
  body: string;
}

const unquote = (value: string) => value.replace(/^(["'])(.*)\1$/, '$2');

/**
 * A note's properties and its text. Properties are the YAML between a first
 * line `---` and the next; only plain ones (`key: value`, and lists) are read,
 * anything deeper is shown as written.
 */
export function noteParts(text: string): NoteParts {
  const top = /^\uFEFF?---[ \t]*\r?\n([\s\S]*?)(?<=\n)---[ \t]*(?:\r?\n|$)/.exec(text);
  if (!top) return { properties: [], body: text };
  const properties: NoteParts['properties'] = [];
  for (const line of top[1].replaceAll('\r', '').split('\n')) {
    if (!line.trim() || line.startsWith('#')) continue;
    const entry = /^([^\s:#-][^:]*):(?:\s+(.*))?$/.exec(line);
    if (entry) {
      const value = (entry[2] ?? '').trim();
      const list = /^\[(?!\[)(.*)\]$/.exec(value);
      properties.push([entry[1].trim(), list ? list[1].split(',').map((v) => unquote(v.trim())).join(', ') : unquote(value)]);
      continue;
    }
    const last = properties.at(-1);
    // Not properties at all: a rule at the top, and text up to the next one.
    if (!last) return { properties: [], body: text };
    const item = /^\s*-\s+(.*)$/.exec(line);
    last[1] += `${last[1] && (item ? ', ' : ' ')}${unquote((item ? item[1] : line).trim())}`;
  }
  return { properties, body: text.slice(top[0].length) };
}

/** A note's name, as Obsidian shows it: its file's, without the folder and `.md`. */
export const noteName = (path: string) => (path.split('/').pop() ?? path).replace(MARKDOWN, '');


// --- Links between notes --------------------------------------------------

/** `Note#Heading` as the note's name ('' for the note it stands in) and the heading. */
export function splitTarget(target: string): { note: string; heading: string | null } {
  const hash = target.indexOf('#');
  if (hash < 0) return { note: target.trim(), heading: null };
  return { note: target.slice(0, hash).trim(), heading: target.slice(hash + 1).trim() || null };
}

/** What a link without words of its own shows: `Note › Heading`. */
export const linkLabel = (target: string) =>
  target
    .split('#')
    .map((part) => part.trim())
    .filter(Boolean)
    .join(' › ');

// macOS may give a name's accents as separate characters.
const plain = (name: string) => name.normalize('NFC').toLowerCase();

const folderOf = (path: string) => path.slice(0, path.lastIndexOf('/') + 1);

/** `path` with its `.` and `..` followed; null when it climbs out. */
function followed(path: string): string | null {
  const out: string[] = [];
  for (const part of path.split('/')) {
    if (part === '' || part === '.') continue;
    if (part === '..') {
      if (!out.length) return null;
      out.pop();
    } else out.push(part);
  }
  return out.join('/');
}

const byName = new WeakMap<NoteNames, Map<string, string[]>>();
function filesNamed(names: NoteNames, name: string): string[] {
  let index = byName.get(names);
  if (!index) {
    index = new Map();
    for (const file of names.files) {
      const key = plain(file.slice(file.lastIndexOf('/') + 1));
      const same = index.get(key);
      if (same) same.push(file);
      else index.set(key, [file]);
    }
    byName.set(names, index);
  }
  return index.get(name) ?? [];
}

/**
 * The file `note`, a link's words in the file `from`, names: as Obsidian finds
 * it, by its name anywhere below `names.root`, in either case, with or without
 * `.md`; folders before the name narrow it. Of several, the one at just that
 * path, then the one beside `from`, then the one in the fewest folders.
 */
export function findNote(names: NoteNames, from: string, note: string): string | null {
  if (!note) return from;
  const root = names.root ? `${names.root}/` : '';
  const relative = /^\.\.?\//.test(note);
  const asked = followed(relative ? folderOf(from) + note : note);
  if (!asked) return null;
  for (const ending of ['.md', '']) {
    const path = plain(asked + ending);
    const found = filesNamed(names, path.slice(path.lastIndexOf('/') + 1)).filter((file) =>
      relative ? plain(file) === path : plain(`/${file}`).endsWith(`/${path}`),
    );
    if (!found.length) continue;
    const rank = (file: string) => [plain(file) === plain(root) + path ? 0 : 1, folderOf(file) === folderOf(from) ? 0 : 1, file.split('/').length];
    return found.reduce((best, file) => {
      const [a, b] = [rank(best), rank(file)];
      const differs = a.findIndex((v, i) => v !== b[i]);
      return differs >= 0 ? (b[differs] < a[differs] ? file : best) : file < best ? file : best;
    });
  }
  return null;
}

/** A Markdown link's address as the file and heading it names, its `%20`s read; a line number after the file is left out. */
export function splitAddress(href: string): { note: string; heading: string | null } {
  const decoded = (words: string) => {
    try {
      return decodeURIComponent(words);
    } catch {
      // As written.
      return words;
    }
  };
  // `%23` is a `#` in a name: the heading's comes off first.
  const { note, heading } = splitTarget(href);
  return { note: decoded(note).replace(/:\d+(?::\d+)?$/, ''), heading: heading === null ? null : decoded(heading) };
}

/** The file `note`, from a Markdown link's address in the file `from`, names: beside it, as Markdown has it. */
export const besideNote = (from: string, note: string) => (note.startsWith('/') ? null : followed(folderOf(from) + note) || null);

/** The same from `root`, as Obsidian also writes addresses. */
export const belowRoot = (root: string, note: string) => (/^\.\.?\//.test(note) ? null : followed(`${root}/${note}`) || null);

/** A heading's words, for finding the one a link names: Obsidian's links leave out some signs, GitHub's join the words with `-`. */
export const headingKey = (words: string) =>
  words
    .normalize('NFC')
    .toLowerCase()
    .replace(/[^\p{L}\p{N}]+/gu, ' ')
    .trim();

// --- In the parsed Markdown -----------------------------------------------

/** A node of the parsed Markdown: what is used of one here. */
interface MdNode {
  type: string;
  value?: string;
  checked?: boolean | null;
  children?: MdNode[];
  data?: { hName?: string; hProperties?: Record<string, unknown> };
}

/** The callouts Obsidian knows, by what they look like; its other names for one lead to it. */
const CALLOUTS: Record<string, string> = {
  note: 'note',
  info: 'info',
  todo: 'todo',
  abstract: 'abstract',
  summary: 'abstract',
  tldr: 'abstract',
  tip: 'tip',
  hint: 'tip',
  important: 'important',
  success: 'success',
  check: 'success',
  done: 'success',
  question: 'question',
  help: 'question',
  faq: 'question',
  warning: 'warning',
  caution: 'warning',
  attention: 'warning',
  failure: 'failure',
  fail: 'failure',
  missing: 'failure',
  danger: 'danger',
  error: 'danger',
  bug: 'bug',
  example: 'example',
  quote: 'quote',
  cite: 'quote',
};

const element = (type: string, name: string, properties: Record<string, unknown>, children: MdNode[]): MdNode => ({
  type,
  data: { hName: name, hProperties: properties },
  children,
});

/** A quote that begins `[!kind]` as a callout: the words after it on that line are its title, `-` folds it. */
function callout(quote: MdNode): MdNode | null {
  const [first, ...rest] = quote.children ?? [];
  const [lead, ...inline] = first?.type === 'paragraph' ? (first.children ?? []) : [];
  if (lead?.type !== 'text') return null;
  const mark = /^\[!([^\]\n]+)\]([+-]?)[ \t]*/.exec(lead.value ?? '');
  if (!mark) return null;
  const words = [{ ...lead, value: lead.value!.slice(mark[0].length) }, ...inline];
  const title: MdNode[] = [];
  let body: MdNode[] = [];
  for (const [i, node] of words.entries()) {
    const end = node.type === 'break' ? 0 : node.type === 'text' ? node.value!.indexOf('\n') : -1;
    if (end < 0) {
      title.push(node);
      continue;
    }
    if (node.type === 'text') {
      title.push({ ...node, value: node.value!.slice(0, end) });
      body.push({ ...node, value: node.value!.slice(end + 1) });
    }
    body = [...body, ...words.slice(i + 1)];
    break;
  }
  const name = mark[1].trim().toLowerCase();
  const said = title.some((node) => node.type !== 'text' || node.value!.trim());
  const shown = said ? title : [{ type: 'text', value: name.charAt(0).toUpperCase() + name.slice(1) }];
  // Its own names only: `constructor` is one of every object's.
  const properties = { kind: Object.hasOwn(CALLOUTS, name) ? CALLOUTS[name] : 'note', fold: mark[2] };
  const below = body.some((node) => node.type !== 'text' || node.value) ? [{ type: 'paragraph', children: body }, ...rest] : rest;
  return element('callout', 'note-callout', properties, [
    element('calloutTitle', 'note-callout-title', properties, shown),
    ...(below.length ? [element('calloutBody', 'div', { className: ['callout-body'] }, below)] : []),
  ]);
}

/** `300` or `300x200`, as Obsidian has a picture's size after a bar, in pixels. */
export function pictureSize(words: string): { width?: number; height?: number } {
  const size = /^(\d{1,4})(?:x(\d{1,4}))?$/.exec(words.trim());
  return size ? { width: Number(size[1]), ...(size[2] ? { height: Number(size[2]) } : {}) } : {};
}

/** A Markdown picture's words, and the size Obsidian lets stand after a bar in them. */
export function sizedWords(alt: string): [string, { width?: number; height?: number }] {
  const bar = alt.lastIndexOf('|');
  const size = pictureSize(alt.slice(bar + 1));
  return size.width === undefined ? [alt, {}] : [alt.slice(0, Math.max(bar, 0)).trim(), size];
}

/** What a file is, for its card, by its ending; and whether it is a picture the page draws. */
export function fileKind(file: string): { kind: string; picture: boolean } {
  const ending = /\.([A-Za-z0-9]{1,8})$/.exec(file)?.[1].toLowerCase() ?? '';
  const picture = ['png', 'jpg', 'jpeg', 'gif', 'webp', 'avif', 'bmp'].includes(ending);
  const names: Record<string, string> = { docx: 'Word', xlsx: 'Excel', pptx: 'PowerPoint', eml: 'Email', mp4: 'Video', mov: 'Video', mp3: 'Audio', m4a: 'Audio' };
  return { kind: Object.hasOwn(names, ending) ? names[ending] : ending ? ending.toUpperCase() : 'File', picture };
}

/** The text of `node` with its `[[links]]` and `![[embeds]]` as nodes of their own. */
function linksIn(text: string): MdNode[] {
  const out: MdNode[] = [];
  let from = 0;
  for (const link of text.matchAll(/(!?)\[\[([^[\]\n]+)\]\]/g)) {
    if (link.index > from) out.push({ type: 'text', value: text.slice(from, link.index) });
    from = link.index + link[0].length;
    const bar = link[2].indexOf('|');
    const target = (bar < 0 ? link[2] : link[2].slice(0, bar)).trim();
    const embed = link[1] === '!';
    const after = bar < 0 ? '' : link[2].slice(bar + 1).trim();
    // After an embed's bar comes its size, not words for it.
    const words = (!embed && after) || linkLabel(target);
    out.push(element('noteLink', 'note-link', { to: target, embed, ...(embed ? pictureSize(after) : {}) }, [{ type: 'text', value: words }]));
  }
  if (from < text.length) out.push({ type: 'text', value: text.slice(from) });
  return out;
}

const textOf = (node: MdNode): string => node.value ?? (node.children ?? []).map(textOf).join('');

/** Up to this many characters, a table's cell stays on one line: a date, a price, a name. */
const SHORT_CELL = 26;

function shortCells(table: MdNode) {
  const rows = (table.children ?? []).slice(1);
  const columns = table.children?.[0]?.children?.length ?? 0;
  for (let c = 0; c < columns; c++) {
    if (rows.some((row) => textOf(row.children?.[c] ?? { type: 'text' }).length > SHORT_CELL)) continue;
    for (const row of rows) {
      const cell = row.children?.[c];
      if (cell) cell.data = { ...cell.data, hProperties: { ...cell.data?.hProperties, className: ['short'] } };
    }
  }
}

/**
 * How deep quotes and lists may go in each other. Some way past a thousand the
 * browser fails as it lays the page out, which takes the whole window and
 * can't be caught; this can, and the pane then offers the source.
 */
const MAX_DEPTH = 200;

/** The colours a highlight can begin with, as Obsidian has them. */
const MARK_COLOURS: Record<string, string> = {
  '🔴': 'red',
  '🟥': 'red',
  '🟠': 'orange',
  '🟧': 'orange',
  '🟡': 'yellow',
  '🟨': 'yellow',
  '🟢': 'green',
  '🟩': 'green',
  '🔵': 'blue',
  '🟦': 'blue',
  '🟣': 'purple',
  '🟪': 'purple',
};

function mark(node: MdNode): MdNode {
  const [first, ...rest] = node.children ?? [];
  const sign = first?.type === 'text' ? String.fromCodePoint(first.value?.codePointAt(0) ?? 32) : '';
  const colour = Object.hasOwn(MARK_COLOURS, sign) ? MARK_COLOURS[sign] : undefined;
  return element('mark', 'mark', colour ? { 'data-colour': colour } : {}, colour ? [{ ...first, value: first.value!.slice(sign.length) }, ...rest] : (node.children ?? []));
}

const BREAK = /<br\s*\/?>/i;
/** HTML that is only `<br>`s, and words between them, as line breaks; null for any other. */
function lineBreaks(html: string): MdNode[] | null {
  const parts = html.split(BREAK);
  if (parts.length < 2 || parts.some((part) => part.includes('<'))) return null;
  return parts.flatMap((words, i) => [...(i ? [{ type: 'break' }] : []), ...(words.trim() ? [{ type: 'text', value: words.trim() }] : [])]);
}

/** `text` without the spaces at its end; a pattern would try each run of them in it from every place. */
function withoutEnd(text: string): string {
  let end = text.length;
  while (end && (text[end - 1] === ' ' || text[end - 1] === '\t')) end--;
  return text.slice(0, end);
}

/** Whether `node` is `<br>`. */
const isBreak = (node: MdNode | undefined) => node?.type === 'html' && /^<br\s*\/?>$/i.test(node.value ?? '');

/** Whether what is drawn before the comment at `all[i - 1]` ends in a space, or is nothing. */
function spaceBefore(all: readonly MdNode[], i: number): boolean {
  let last = i - 1;
  while (last >= 0 && all[last].type === 'noteComment') last--;
  return last < 0 || isBreak(all[last]) || /\s$/.test(textOf(all[last]));
}

/** `text` with a line break at each line's end. */
const broken = (text: MdNode): MdNode[] =>
  text.type === 'text' && text.value!.includes('\n')
    ? text.value!.split('\n').flatMap((line, i) => [...(i ? [{ type: 'break' }] : []), ...(line ? [{ type: 'text', value: line }] : [])])
    : [text];

function walk(node: MdNode, breaks: boolean, linked: boolean, depth = 0) {
  if (!node.children) return;
  if (depth > MAX_DEPTH) throw new Error('nested too deep to show as a page');
  const inLink = linked || node.type === 'link' || node.type === 'linkReference';
  node.children = node.children.flatMap((child, i, all) => {
    if (child.type === 'text') {
      // One space where a comment stood between two, and none beside a break: as they are drawn, for Find.
      if (i && /^[ \t]/.test(child.value!) && (isBreak(all[i - 1]) || (all[i - 1].type === 'noteComment' && spaceBefore(all, i)))) child = { ...child, value: child.value!.replace(/^[ \t]+/, '') };
      if (isBreak(all[i + 1])) child = { ...child, value: withoutEnd(child.value!) };
      const words = inLink ? [child] : linksIn(child.value ?? '');
      return breaks ? words.flatMap(broken) : words;
    }
    // A comment is for who writes the file. What stands behind one of several lines is text.
    if (child.type === 'noteComment') {
      if (!child.children?.length) return [];
      child = { type: 'paragraph', children: child.children };
    }
    if (child.type === 'html' && /^<!--[\s\S]*-->$/.test((child.value ?? '').trim())) return [];
    if (child.type === 'noteFormula') return breaks ? [{ type: 'paragraph', children: broken(child.children![0]) }] : [{ ...child, type: 'paragraph' }];
    if (child.type === 'html') {
      const lines = lineBreaks(child.value ?? '');
      // By itself it is a block, else among words.
      if (lines) return node.type === 'paragraph' || lines.every((line) => line.type === 'break') ? lines : [{ type: 'paragraph', children: lines }];
    }
    const now = child.type === 'blockquote' ? (callout(child) ?? child) : child.type === 'noteMark' ? mark(child) : child;
    walk(now, breaks, inLink, depth + 1);
    if (now.type === 'table') shortCells(now);
    // A finished task's own words, without the list below it.
    const words = now.type === 'listItem' && now.checked ? now.children?.[0] : undefined;
    if (words?.type === 'paragraph') words.children = [element('doneTask', 'span', { className: ['task-done'] }, words.children ?? [])];
    return [now];
  });
}

/**
 * The remark plugin: links between notes, callouts, and what the look needs
 * to know of tasks and tables. In a `vault` also highlights and comments: in
 * another file `a==1.2` and `%%time` are what they say. There a line's end can
 * be one on the page too (`breaks`); Markdown joins the lines.
 */
export function remarkNote(this: unknown, { vault }: { vault?: Vault } = {}) {
  if (vault) {
    const self = this as { parser?: (text: string, file: unknown) => unknown; data(): { micromarkExtensions?: unknown[]; fromMarkdownExtensions?: unknown[] } };
    let lines = new NoteLines('');
    const { parser } = self;
    self.parser = (text, file) => {
      lines = new NoteLines(text);
      return parser!(text, file);
    };
    const data = self.data();
    (data.micromarkExtensions ??= []).push(noteSyntax(() => lines));
    (data.fromMarkdownExtensions ??= []).push(noteTree);
  }
  return (tree: unknown) => walk(tree as MdNode, vault === 'breaks', false);
}
