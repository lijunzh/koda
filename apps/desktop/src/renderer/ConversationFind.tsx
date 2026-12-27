// Find in the conversation, as Codex's app finds with Cmd+F in a thread: a
// bar over the conversation's top right, with how many matches and which,
// Enter or the arrows for the next and Shift+Enter for the one before, Esc
// to close. Matches are marked with the browser's highlights (CSS Custom
// Highlight API), so the conversation's own markup stays as it is; it finds
// what the conversation shows, in the view chosen (Verbose shows more).
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { FindBar } from './FindBar';
import { findRanges, markFound } from './findText';

interface Props {
  /** The conversation's scrolling element, whose text is searched. */
  scroller: React.RefObject<HTMLDivElement | null>;
  /** Changes whenever the conversation does, to search it again. */
  version: unknown;
  /** A match was brought into view: the conversation stops following new output. */
  onJump(): void;
}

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
    ranges.current = root && query ? findRanges(root, query) : [];
    setCount(ranges.current.length);
  }, [query, version, scroller]);

  // The matches marked, the current one apart; it is brought into view.
  const current = count ? Math.min(at, count - 1) : -1;
  useLayoutEffect(() => {
    const view = scroller.current?.ownerDocument.defaultView;
    markFound(ranges, view && ranges.current.length ? { view, all: ranges.current, current: ranges.current[current] ?? null } : null);
  }, [current, count, query, version, scroller]);
  useEffect(() => {
    const range = ranges.current[current];
    if (!range) return;
    onJump();
    range.startContainer.parentElement?.scrollIntoView({ block: 'center' });
    // `onJump` is the conversation's; the match is what moves.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [current, count, query]);

  // Closed with the thread: no marks left behind.
  useEffect(() => () => markFound(ranges, null), []);

  if (query === null) return null;
  const step = (by: number) => count && setAt((i) => (Math.min(i, count - 1) + by + count) % count);
  const close = () => {
    setQuery(null);
    setAt(0);
  };
  return (
    <FindBar
      label="Find in conversation"
      testId="conversation-find"
      query={query}
      count={count}
      current={current}
      box={box}
      onQuery={(text) => {
        setQuery(text);
        setAt(0);
      }}
      onStep={step}
      onClose={close}
    />
  );
}
