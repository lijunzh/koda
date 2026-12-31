// Finding words in what is drawn: the conversation (`ConversationFind`) and
// the file open in Files (`FileFind`).

/** `text` in small letters, each where it was: a few capitals have a longer small one (İ), and stay. */
function lower(text: string): string {
  const all = text.toLowerCase();
  if (all.length === text.length) return all;
  return Array.from(text, (c) => (c.toLowerCase().length === c.length ? c.toLowerCase() : c)).join('');
}

/** `text` with every kind of space as the plain one: they look the same. */
const plain = (text: string) => (/[^\S\n ]/.test(text) ? text.replace(/[^\S\n]/g, ' ') : text);

/** Where `query` begins in `text`, in order; letters in either case. */
export function matchesIn(text: string, query: string): number[] {
  const [all, needle] = [lower(plain(text)), lower(plain(query))];
  const starts: number[] = [];
  if (!needle) return starts;
  for (let at = all.indexOf(needle); at >= 0; at = all.indexOf(needle, at + needle.length)) starts.push(at);
  return starts;
}

/** The last of `sorted` that is at most `most`, by its place there; -1 when all are more. */
export function lastUpTo(sorted: readonly number[], most: number): number {
  let [low, high] = [0, sorted.length];
  while (low < high) {
    const middle = (low + high) >> 1;
    if (sorted[middle] <= most) low = middle + 1;
    else high = middle;
  }
  return low - 1;
}

/** The one part of `was` that differs in `now`, and what is there now. */
export function changedPart(was: string, now: string): { from: number; to: number; insert: string } {
  const least = Math.min(was.length, now.length);
  let start = 0;
  while (start < least && was.charCodeAt(start) === now.charCodeAt(start)) start++;
  let end = 0;
  while (end < least - start && was.charCodeAt(was.length - 1 - end) === now.charCodeAt(now.length - 1 - end)) end++;
  return { from: start, to: was.length - end, insert: now.slice(start, now.length - end) };
}

/** Where `at` in `was` is in `now`, the same text but for one part of it; in that part, where that begins. */
export function movedTo(was: string, now: string, at: number): number {
  if (was === now) return at;
  const { from, to } = changedPart(was, now);
  if (at < from) return at;
  return at >= to ? at + now.length - was.length : from;
}

/** What begins a line of its own: words don't go on from one into the next. */
const BLOCKS = new Set(
  'ADDRESS ARTICLE ASIDE BLOCKQUOTE BUTTON DD DETAILS DIV DL DT FIGCAPTION FIGURE FOOTER FORM H1 H2 H3 H4 H5 H6 HEADER LI MAIN NAV OL P PRE SECTION SUMMARY TABLE TD TH TR UL'.split(' '),
);
function blockOf(parent: Node, root: Node): Node {
  let at: Node | null = parent;
  while (at && at !== root && !BLOCKS.has((at as Element).tagName)) at = at.parentNode;
  return at ?? root;
}

/** The text drawn under an element, and which part of the page each piece of it is. */
export interface DrawnText {
  text: string;
  nodes: readonly Text[];
  /** Where each node's text begins in `text`. */
  starts: readonly number[];
  rangeAt(start: number, length: number): Range;
}

/** The text under `root` as it reads: words go on through a link or bold ones, and over a line's end, but not into the next paragraph. */
export function drawnText(root: Node): DrawnText {
  const nodes: Text[] = [];
  const starts: number[] = [];
  const parts: string[] = [];
  let length = 0;
  let block: Node | null = null;
  let parent: Node | null = null;
  const walker = root.ownerDocument!.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode() as Text | null; node; node = walker.nextNode() as Text | null) {
    // The button on a block of code isn't part of what it says.
    if (node.parentElement?.className === 'copy') continue;
    if (node.parentNode !== parent) {
      parent = node.parentNode!;
      const now = blockOf(parent, root);
      if (block && now !== block) {
        parts.push('\n');
        length++;
      }
      block = now;
    }
    nodes.push(node);
    starts.push(length);
    // A line's end is drawn as a space, but in code, where nobody looks for one either.
    const { data } = node;
    parts.push(data.includes('\n') ? data.replaceAll('\n', ' ') : data);
    length += data.length;
  }
  return {
    text: parts.join(''),
    nodes,
    starts,
    rangeAt(start, size) {
      const range = root.ownerDocument!.createRange();
      const first = lastUpTo(starts, start);
      const last = lastUpTo(starts, start + size - 1);
      range.setStart(nodes[first], start - starts[first]);
      range.setEnd(nodes[last], start + size - starts[last]);
      return range;
    },
  };
}

/** The ranges of `query` in the text under `root`, in order; letters in either case. */
export function findRanges(root: Node, query: string): Range[] {
  if (!query) return [];
  const drawn = drawnText(root);
  return matchesIn(drawn.text, query).map((start) => drawn.rangeAt(start, query.length));
}

interface Found {
  /** The window they are in: a pane can have its own. */
  view: Window & typeof globalThis;
  all: readonly Range[];
  current: Range | null;
}
/** Each find bar's matches: a window's highlights are one set for all of them. */
const found = new Map<object, Found>();

/** Mark what `bar` found, in place of what it had marked; null, nothing. */
export function markFound(bar: object, now: Found | null): void {
  const views = new Set([found.get(bar)?.view, now?.view]);
  if (now) found.set(bar, now);
  else found.delete(bar);
  for (const view of views) {
    // A window that has closed has none.
    if (!view?.CSS?.highlights) continue;
    const here = [...found.values()].filter((f) => f.view === view);
    const [all, current] = [new view.Highlight(), new view.Highlight()];
    // One by one: spread, a very common letter is more arguments than a call can have.
    for (const f of here) {
      for (const range of f.all) all.add(range);
      if (f.current) current.add(f.current);
    }
    current.priority = 1;
    view.CSS.highlights.set('koda-find', all);
    view.CSS.highlights.set('koda-find-current', current);
  }
}
