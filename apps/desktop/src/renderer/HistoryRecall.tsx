// What was typed before, for a prompt box: ↑ on the first line and ↓ on the
// last walk it, Ctrl+R searches it, as Claude Code's prompt box does. The
// entries are Koda's history.jsonl, shared with the TUI (`main/history.ts`);
// the steps are `promptHistory.ts`.
import { type KeyboardEvent, type ReactNode, type RefObject, useEffect, useRef, useState } from 'react';
import { NO_RECALL, onFirstLine, onLastLine, type Recall, recallDown, recallUp, searchHistory } from './promptHistory';

export interface PromptHistory {
  /** Add what was sent, in session `sessionId`. */
  remember(typed: string, sessionId: string): void;
  /** The box's text was typed into: a walk through the history ends. */
  typed(): void;
  /** Handle ↑, ↓ or Ctrl+R in the box holding `text`; whether it was taken. */
  key(e: KeyboardEvent<HTMLTextAreaElement>, text: string): boolean;
  /** Ctrl+R's search list, to draw above the box, while it is open. */
  search: ReactNode;
}

/** The history for one prompt box: `put` sets the box's text, `box` gets the focus back. */
export function usePromptHistory(put: (typed: string) => void, box: RefObject<HTMLTextAreaElement | null>): PromptHistory {
  const [entries, setEntries] = useState<string[]>([]);
  useEffect(() => {
    void window.koda.history().then(setEntries, () => {});
  }, []);
  const recall = useRef<Recall>(NO_RECALL);
  const [searching, setSearching] = useState<string | null>(null);
  const close = () => {
    setSearching(null);
    box.current?.focus();
  };
  return {
    remember(typed, sessionId) {
      recall.current = NO_RECALL;
      setEntries((now) => [...now, typed]);
      void window.koda.appendHistory({ sessionId, text: typed }).catch(() => {});
    },
    typed() {
      recall.current = NO_RECALL;
    },
    key(e, text) {
      if (e.key === 'r' && e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey) {
        e.preventDefault();
        setSearching('');
        return true;
      }
      if ((e.key !== 'ArrowUp' && e.key !== 'ArrowDown') || e.shiftKey || e.altKey || e.metaKey || e.ctrlKey) return false;
      const at = e.currentTarget.selectionStart;
      if (at !== e.currentTarget.selectionEnd) return false;
      const step =
        e.key === 'ArrowUp'
          ? onFirstLine(text, at)
            ? recallUp(entries, recall.current, text)
            : null
          : onLastLine(text, at)
            ? recallDown(entries, recall.current)
            : null;
      if (!step) return false;
      e.preventDefault();
      recall.current = step.recall;
      put(step.text);
      return true;
    },
    search:
      searching === null ? null : (
        <HistorySearch
          entries={entries}
          query={searching}
          onQuery={setSearching}
          onPick={(typed) => {
            recall.current = NO_RECALL;
            put(typed);
            close();
          }}
          onClose={close}
        />
      ),
  };
}

/**
 * Ctrl+R's search over what was typed before, newest first, as Claude Code's
 * prompt box searches it: ↑/↓ move, Enter puts the prompt in the box to
 * edit or send, Esc closes.
 */
export function HistorySearch({
  entries,
  query,
  onQuery,
  onPick,
  onClose,
}: {
  entries: readonly string[];
  query: string;
  onQuery(query: string): void;
  onPick(typed: string): void;
  onClose(): void;
}) {
  const found = searchHistory(entries, query, 8);
  const [picked, setPicked] = useState(0);
  const at = Math.min(picked, Math.max(0, found.length - 1));
  return (
    <div className="history-search" data-testid="history-search">
      <input
        autoFocus
        aria-label="Search earlier prompts"
        placeholder="Search earlier prompts"
        value={query}
        onChange={(e) => {
          onQuery(e.target.value);
          setPicked(0);
        }}
        onBlur={onClose}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            e.preventDefault();
            onClose();
          } else if (e.key === 'ArrowDown') {
            e.preventDefault();
            setPicked(Math.min(at + 1, found.length - 1));
          } else if (e.key === 'ArrowUp') {
            e.preventDefault();
            setPicked(Math.max(at - 1, 0));
          } else if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
            e.preventDefault();
            if (found[at] !== undefined) onPick(found[at]);
          }
        }}
      />
      {found.length === 0 ? (
        <p className="meta">{entries.length ? 'No earlier prompt matches' : 'Nothing typed yet'}</p>
      ) : (
        <ul role="listbox" aria-label="Earlier prompts">
          {found.map((typed, i) => (
            <li
              key={typed}
              role="option"
              aria-selected={i === at}
              onMouseDown={(e) => {
                e.preventDefault();
                onPick(typed);
              }}
            >
              {typed}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

