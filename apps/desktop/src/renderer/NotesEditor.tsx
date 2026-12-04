// Koda's notes, to view and edit, as Claude Code's desktop app opens its
// auto memory from the Environment card's Memory. The project's notes, or
// the ones every project reads; saved whole through the host's locked
// writer (`session/memory/write`), since the model may save to them too.
import { useEffect, useState } from 'react';
import type { MemoryScope } from '../protocol/types.gen';
import { call } from './bridge';
import { CodeEditor } from './CodeEditor';

const SCOPES: { scope: MemoryScope; label: string }[] = [
  { scope: 'project', label: 'This project' },
  { scope: 'global', label: 'All projects' },
];

export function NotesEditor({ sessionId, onClose }: { sessionId: string; onClose(): void }) {
  const [scope, setScope] = useState<MemoryScope>('project');
  const [notes, setNotes] = useState<Record<MemoryScope, { path: string; text: string }> | null>(null);
  const [text, setText] = useState('');
  const [status, setStatus] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    call('session/memory/read', { sessionId }).then(
      (answer) => {
        if (!live) return;
        const read = Object.fromEntries(answer.notes.map((n) => [n.scope, { path: n.path, text: n.text ?? '' }])) as Record<
          MemoryScope,
          { path: string; text: string }
        >;
        setNotes(read);
        setText(read.project?.text ?? '');
      },
      (e: Error) => live && setStatus(e.message),
    );
    return () => {
      live = false;
    };
  }, [sessionId]);
  const pick = (next: MemoryScope) => {
    if (!notes) return;
    setNotes({ ...notes, [scope]: { ...notes[scope], text } });
    setScope(next);
    setText(notes[next].text);
    setStatus(null);
  };
  const save = () => {
    setStatus('Saving…');
    call('session/memory/write', { sessionId, scope, text }).then(
      () => {
        if (notes) setNotes({ ...notes, [scope]: { ...notes[scope], text } });
        setStatus('Saved. The next turn reads it.');
      },
      (e: Error) => setStatus(`Not saved: ${e.message}`),
    );
  };
  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="notes-editor" role="dialog" aria-modal="true" aria-label="Memory" data-testid="notes-editor">
        <header>
          <strong>Memory</strong>
          <div className="segmented">
            {SCOPES.map(({ scope: s, label }) => (
              <button key={s} className={s === scope ? 'selected' : ''} onClick={() => pick(s)}>
                {label}
              </button>
            ))}
          </div>
        </header>
        <p className="meta notes-path">
          Koda's notes, which the model reads at the start of each turn as background
          {notes ? ` (${notes[scope].path})` : ''}.
        </p>
        <div className="notes-body">
          {notes && <CodeEditor key={scope} path="MEMORY.md" text={text} wrap tabSize={2} onChange={setText} />}
        </div>
        <footer className="actions">
          {status && <span className="meta">{status}</span>}
          <button className="primary" disabled={!notes} onClick={save}>
            Save
          </button>
          <button onClick={onClose}>Close</button>
        </footer>
      </div>
    </div>
  );
}

/** The session folder's own instruction file among `sources`, by its name there; none, null. */
export function folderInstructionFile(sources: readonly string[] | null | undefined, folder: string | null): string | null {
  if (!folder || !sources) return null;
  const base = folder.replace(/\/+$/, '');
  for (const source of sources) {
    const at = source.lastIndexOf('/');
    if (source.slice(0, at) === base) return source.slice(at + 1);
  }
  return null;
}
