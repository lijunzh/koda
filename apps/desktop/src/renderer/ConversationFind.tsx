// Find in the conversation, as Codex's app finds with Cmd+F in a thread: a
// bar over the conversation's top right, with how many matches and which,
// Enter or the arrows for the next and Shift+Enter for the one before, Esc
// to close. Matches are marked with the browser's highlights (CSS Custom
// Highlight API), so the conversation's own markup stays as it is; it finds
// what the conversation shows, in the view chosen (Verbose shows more).
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { ChevronDownIcon, ChevronUpIcon, CloseIcon, SearchIcon } from './Icons';

/** The ranges of `query` in the text under `root`, in order; letters in either case. */
export function findRanges(root: Node, query: string): Range[] {
  const needle = query.toLowerCase();
  if (!needle) return [];
  const ranges: Range[] = [];
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const text = (node.nodeValue ?? '').toLowerCase();
    for (let at = text.indexOf(needle); at >= 0; at = text.indexOf(needle, at + needle.length)) {
      const range = document.createRange();
      range.setStart(node, at);
      range.setEnd(node, at + needle.length);
      ranges.push(range);
    }
  }
  return ranges;
}

interface Props {
  /** The conversation's scrolling element, whose text is searched. */
  scroller: React.RefObject<HTMLDivElement | null>;
  /** Changes whenever the conversation does, to search it again. */
  version: unknown;
  /** A match was brought into view: the conversation stops following new output. */
  onJump(): void;
}

const ALL = 'koda-find';
const CURRENT = 'koda-find-current';

export function ConversationFind({ scroller, version, onJump }: Props) {
  const [query, setQuery] = useState<string | null>(null);
  const [at, setAt] = useState(0);
  const [count, setCount] = useState(0);
  const box = useRef<HTMLInputElement>(null);
  const ranges = useRef<Range[]>([]);

  // Cmd+F with the keyboard in this conversation's column, in the pane in
  // front; with it in the side panel, that pane finds in itself; with it
  // nowhere, Changes finds when it shows, as it did before this.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.shiftKey || e.altKey || e.key.toLowerCase() !== 'f') return;
      const column = scroller.current?.closest('.conversation-column');
      if (!column || (column as HTMLElement).offsetParent === null) return;
      const active = document.activeElement;
      if (!active || !column.contains(active)) {
        if (active?.closest('.side-panel')) return;
        const changes = document.querySelector<HTMLElement>('.side-panel [data-testid="review"]');
        if (changes && changes.offsetParent !== null) return;
      }
      const pane = column.closest('.pane');
      if (pane && !pane.classList.contains('focused') && document.querySelectorAll('.pane').length > 1) return;
      e.preventDefault();
      setQuery((q) => q ?? '');
      requestAnimationFrame(() => box.current?.select());
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [scroller]);

  // Search again as the query or the conversation changes.
  useLayoutEffect(() => {
    const root = scroller.current;
    const highlights = (CSS as unknown as { highlights?: Map<string, unknown> }).highlights;
    if (!root || query === null) {
      highlights?.delete(ALL);
      highlights?.delete(CURRENT);
      ranges.current = [];
      setCount(0);
      return;
    }
    ranges.current = findRanges(root, query);
    setCount(ranges.current.length);
    const Highlight = (window as unknown as { Highlight?: new (...ranges: Range[]) => unknown }).Highlight;
    if (highlights && Highlight) highlights.set(ALL, new Highlight(...ranges.current));
  }, [query, version, scroller]);

  // The current match: marked apart and brought into view.
  const current = count ? Math.min(at, count - 1) : -1;
  useEffect(() => {
    const highlights = (CSS as unknown as { highlights?: Map<string, unknown> }).highlights;
    const Highlight = (window as unknown as { Highlight?: new (...ranges: Range[]) => unknown }).Highlight;
    const range = ranges.current[current];
    if (!range) {
      highlights?.delete(CURRENT);
      return;
    }
    if (highlights && Highlight) highlights.set(CURRENT, new Highlight(range));
    onJump();
    range.startContainer.parentElement?.scrollIntoView({ block: 'center' });
    // `onJump` is the conversation's; the match is what moves.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [current, count, query]);

  // Closed with the session: no marks left behind.
  useEffect(
    () => () => {
      const highlights = (CSS as unknown as { highlights?: Map<string, unknown> }).highlights;
      highlights?.delete(ALL);
      highlights?.delete(CURRENT);
    },
    [],
  );

  if (query === null) return null;
  const step = (by: number) => count && setAt((i) => (Math.min(i, count - 1) + by + count) % count);
  const close = () => {
    setQuery(null);
    setAt(0);
  };
  return (
    <div className="conversation-find" data-testid="conversation-find">
      <SearchIcon />
      <input
        ref={box}
        autoFocus
        aria-label="Find in conversation"
        placeholder="Find in conversation"
        value={query}
        onChange={(e) => {
          setQuery(e.target.value);
          setAt(0);
        }}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
            e.preventDefault();
            step(e.shiftKey ? -1 : 1);
          }
          if (e.key === 'Escape') {
            e.preventDefault();
            e.stopPropagation();
            close();
          }
        }}
      />
      <span className="meta" data-testid="conversation-find-count">
        {!query ? '' : count ? `${current + 1} of ${count}` : 'No results'}
      </span>
      <button className="icon-button" aria-label="Previous match" disabled={!count} onClick={() => step(-1)}>
        <ChevronUpIcon size={16} />
      </button>
      <button className="icon-button" aria-label="Next match" disabled={!count} onClick={() => step(1)}>
        <ChevronDownIcon size={16} />
      </button>
      <button className="icon-button" aria-label="Close find" onClick={close}>
        <CloseIcon />
      </button>
    </div>
  );
}
