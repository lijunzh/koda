// The bar that finds words, over the top right of what it looks in, as
// Codex's app has over a thread: how many matches and which, Enter or the
// arrows for the next and Shift+Enter for the one before, Cmd+G and
// Shift+Cmd+G too, Esc to close.
import type { RefObject } from 'react';
import { ChevronDownIcon, ChevronUpIcon, CloseIcon, SearchIcon } from './Icons';

interface Props {
  /** What it looks in: "Find in conversation". */
  label: string;
  testId: string;
  query: string;
  count: number;
  /** Which of them is the current one, from 0. */
  current: number;
  box: RefObject<HTMLInputElement | null>;
  onQuery(query: string): void;
  onStep(by: 1 | -1): void;
  onClose(): void;
}

/** Whether a key goes to the next match (1) or the one before (-1) wherever the keyboard is: Cmd+G. */
export const stepKey = (e: { key: string; metaKey: boolean; ctrlKey: boolean; altKey: boolean; shiftKey: boolean }): 1 | -1 | null =>
  (e.metaKey || e.ctrlKey) && !e.altKey && e.key.toLowerCase() === 'g' ? (e.shiftKey ? -1 : 1) : null;

export function FindBar({ label, testId, query, count, current, box, onQuery, onStep, onClose }: Props) {
  return (
    <div className="find-bar" role="search" data-testid={testId}>
      <SearchIcon />
      <input
        ref={box}
        autoFocus
        aria-label={label}
        placeholder={label}
        spellCheck={false}
        value={query}
        onChange={(e) => onQuery(e.target.value)}
        onKeyDown={(e) => {
          // Cmd+G may be done with: the pane the bar is in hears it first.
          const step = e.defaultPrevented || e.nativeEvent.isComposing ? null : e.key === 'Enter' ? (e.shiftKey ? -1 : 1) : stepKey(e);
          if (step) {
            e.preventDefault();
            onStep(step);
          }
          if (e.key === 'Escape' && !e.nativeEvent.isComposing) {
            e.preventDefault();
            e.stopPropagation();
            onClose();
          }
        }}
      />
      <span className="meta" role="status" data-testid={`${testId}-count`}>
        {!query ? '' : count ? `${current + 1} of ${count}` : 'No results'}
      </span>
      <button className="icon-button" aria-label="Previous match" title="Previous match (⇧⌘G)" disabled={!count} onClick={() => onStep(-1)}>
        <ChevronUpIcon size={16} />
      </button>
      <button className="icon-button" aria-label="Next match" title="Next match (⌘G)" disabled={!count} onClick={() => onStep(1)}>
        <ChevronDownIcon size={16} />
      </button>
      <button className="icon-button" aria-label="Close find" title="Close (Esc)" onClick={onClose}>
        <CloseIcon />
      </button>
    </div>
  );
}
