// `/rewind` with nothing after it: the session's prompts, newest first, to
// pick the turn the conversation goes back to before, as Claude Code's
// rewind menu lists messages and its "Restore conversation" keeps the code.
// Koda takes the turns out of the history only (`session/revert`); files
// they changed stay as they are, as DESIGN.md's "No File Undo" has it.
import { useState } from 'react';
import { promptOf, type TurnView } from './transcript';

interface Props {
  turns: readonly TurnView[];
  /** Take `turn` and every later one out; resolves when done, rejects with why not. */
  onRewind(turn: TurnView): Promise<void>;
  onClose(): void;
}

export function RewindPicker({ turns, onRewind, onClose }: Props) {
  const [picked, setPicked] = useState<TurnView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const newestFirst = [...turns].reverse();
  const after = picked ? turns.length - turns.indexOf(picked) - 1 : 0;
  return (
    <div className="rewind" data-testid="rewind" role="dialog" aria-label="Rewind the conversation">
      <p className="rewind-title">Rewind the conversation to before…</p>
      <ul className="rewind-list">
        {newestFirst.map((turn) => (
          <li key={turn.id}>
            <button className={picked === turn ? 'picked' : ''} onClick={() => setPicked(turn)}>
              {promptOf(turn) || '(no prompt)'}
            </button>
          </li>
        ))}
      </ul>
      {picked && (
        <p className="meta">
          Takes this turn{after ? ` and the ${after} after it` : ''} out of the conversation. Files they changed stay as they are.
        </p>
      )}
      <div className="actions">
        <button
          className="primary"
          disabled={!picked}
          onClick={() => picked && void onRewind(picked).then(onClose, (e: Error) => setError(e.message))}
        >
          Rewind
        </button>
        <button onClick={onClose}>Cancel</button>
        {error && <span className="problem">{error}</span>}
      </div>
    </div>
  );
}
