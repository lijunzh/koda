// `/rewind` with nothing after it, or Esc twice on an empty prompt: the
// prompts you sent in this session, newest first, to pick the turn the
// conversation goes back to before, as Claude Code's rewind menu lists them
// and its "Restore conversation" keeps the code. ↑ and ↓ move, Enter
// rewinds, Esc closes. Koda takes the turns out of the history only
// (`session/revert`); files they changed stay as they are, since Koda keeps
// no file history: git is how a change comes back.
import { useEffect, useRef, useState } from 'react';
import { rewindChoices, type TurnView } from './transcript';

interface Props {
  turns: readonly TurnView[];
  /** Take `turn` and every later one out; resolves when done, rejects with why not. */
  onRewind(turn: TurnView): Promise<void>;
  onClose(): void;
}

export function RewindPicker({ turns, onRewind, onClose }: Props) {
  const choices = rewindChoices(turns);
  // The newest is picked to start with.
  const [index, setIndex] = useState(0);
  const [error, setError] = useState<string | null>(null);
  // A rewind on its way: Enter again sends no second one.
  const [busy, setBusy] = useState(false);
  const list = useRef<HTMLUListElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  // The list takes the keys while it is open; the prompt box has them back
  // after, unless you went on elsewhere meanwhile.
  useEffect(() => {
    const before = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const here = dialog.current;
    list.current?.focus();
    return () => {
      const now = document.activeElement;
      if (!now || now === document.body || here?.contains(now)) before?.focus();
    };
  }, []);
  useEffect(() => {
    list.current?.children[index]?.scrollIntoView?.({ block: 'nearest' });
  }, [index]);
  const picked = choices[Math.min(index, choices.length - 1)];
  const rewind = () => {
    if (!picked || busy) return;
    setBusy(true);
    void onRewind(picked.turn).then(onClose, (e: Error) => {
      setBusy(false);
      setError(e.message);
    });
  };
  return (
    <div
      ref={dialog}
      className="rewind"
      data-testid="rewind"
      role="dialog"
      aria-label="Rewind the conversation"
      // Anywhere in it: ↑ and ↓ move, Esc closes, and Enter rewinds unless a
      // button of its own (Cancel) has the focus.
      onKeyDown={(e) => {
        const onButton = e.target instanceof HTMLButtonElement && !list.current?.contains(e.target);
        if (e.key === 'ArrowDown') setIndex(Math.min(index + 1, choices.length - 1));
        else if (e.key === 'ArrowUp') setIndex(Math.max(index - 1, 0));
        else if (e.key === 'Enter' && !onButton) rewind();
        else if (e.key === 'Escape') onClose();
        else return;
        e.preventDefault();
      }}
    >
      <p className="rewind-title">Rewind the conversation to before…</p>
      {choices.length === 0 ? (
        <p className="meta">No prompt in this session to rewind to.</p>
      ) : (
        <ul
          className="rewind-list"
          ref={list}
          tabIndex={-1}
          role="listbox"
          aria-label="Your prompts"
        >
          {choices.map((choice, i) => (
            <li key={choice.turn.id} role="option" aria-selected={choice === picked}>
              <button className={choice === picked ? 'picked' : ''} tabIndex={-1} onClick={() => setIndex(i)}>
                {choice.prompt}
              </button>
            </li>
          ))}
        </ul>
      )}
      {picked && (
        <p className="meta">
          Takes this turn{picked.after ? ` and the ${picked.after} after it` : ''} out of the conversation. Files they changed stay as they are.
        </p>
      )}
      <div className="actions">
        <button className="primary" disabled={!picked || busy} onClick={rewind}>
          Rewind
        </button>
        <button onClick={onClose}>Cancel</button>
        {error && <span className="problem">{error}</span>}
      </div>
    </div>
  );
}
