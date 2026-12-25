// The session folder's instruction file in a window, as Claude Code's
// desktop app opens it from the Environment card: the text to edit, the
// file's name, Draft for me while there is none, and the user's own
// instructions, which go with every folder, a click away.
import { useEffect, useRef, useState } from 'react';
import { CloseIcon, BackIcon, ChevronRightIcon } from './Icons';

type Scope = 'folder' | 'personal';

interface Props {
  sessionId: string;
  /** The folder's name, for the heading. */
  folder: string;
  /** Have the model draft the file, as `/init`; why it can't, or null once it has started. */
  onDraft(): string | null;
  /** The file was written. */
  onSaved(): void;
  onClose(): void;
}

const READ_ONLY = { binary: "This file isn't text.", tooLarge: 'This file is too large to edit here.' };

const message = (e: Error) => e.message.replace(/^.*refused: /, '');

export function InstructionsDialog({ sessionId, folder, onDraft, onSaved, onClose }: Props) {
  const [scope, setScope] = useState<Scope>('folder');
  const [found, setFound] = useState<Awaited<ReturnType<typeof window.koda.instructions>> | null>(null);
  const [text, setText] = useState('');
  const [status, setStatus] = useState<string | null>(null);
  /** What to do once the unsaved text is let go. */
  const [leaving, setLeaving] = useState<{ go(): void } | null>(null);
  const [saving, setSaving] = useState(false);
  const dialog = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let live = true;
    setFound(null);
    setStatus(null);
    window.koda.instructions({ sessionId, scope }).then(
      (file) => {
        if (!live) return;
        setFound(file);
        setText(file.text ?? '');
      },
      (e: Error) => live && setStatus(message(e)),
    );
    return () => {
      live = false;
    };
  }, [sessionId, scope]);
  useEffect(() => dialog.current?.focus(), []);

  const changed = found !== null && text !== (found.text ?? '');
  /** Go on with `go`, asking first when there is text it would lose. */
  const leave = (go: () => void) => (changed ? setLeaving({ go }) : go());
  const save = () => {
    if (!found || !changed || saving) return;
    setSaving(true);
    window.koda
      .saveInstructions({ sessionId, scope, file: found.file, text, base: found.text })
      .then(
        (saved) => {
          if (!saved) return setStatus(`${found.file} changed on disk since it was opened. Copy your text, then open this window again.`);
          setFound({ ...found, text });
          setLeaving(null);
          setStatus('Saved. Koda reads it from its next turn.');
          onSaved();
        },
        (e: Error) => setStatus(message(e)),
      )
      .finally(() => setSaving(false));
  };
  const draft = () => {
    const refused = onDraft();
    if (refused) setStatus(refused);
    else onClose();
  };

  // On the window: a button that goes, or is disabled, once pressed leaves
  // the focus on nothing.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.isComposing) return;
      if (e.key === 'Escape') {
        e.preventDefault();
        if (leaving) setLeaving(null);
        else leave(onClose);
      }
      if (e.key === 's' && e.metaKey) {
        e.preventDefault();
        save();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  const title = scope === 'folder' ? `Instructions for ${folder}` : 'Personal instructions';
  const editable = found !== null && found.readOnly === null;
  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && leave(onClose)}>
      <div
        ref={dialog}
        className="instructions-dialog"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        tabIndex={-1}
      >
        <header>
          {scope === 'personal' && (
            <button className="icon-button" aria-label="Back to the folder's instructions" onClick={() => leave(() => setScope('folder'))}>
              <BackIcon />
            </button>
          )}
          <h2>{title}</h2>
          <button className="icon-button" aria-label="Close" onClick={() => leave(onClose)}>
            <CloseIcon />
          </button>
        </header>
        <p className="meta">
          {scope === 'folder' ? 'Koda follows this in every session in this folder.' : 'Koda follows this in every session, in any folder.'}
        </p>
        <div className="instructions-text">
          <textarea
            aria-label={title}
            placeholder={scope === 'folder' ? 'What should Koda always know about this project?' : 'What should Koda always know about how you work?'}
            value={text}
            readOnly={!editable}
            spellCheck={false}
            onChange={(e) => {
              setText(e.target.value);
              setStatus(null);
            }}
          />
          {scope === 'folder' && editable && !text.trim() && <button onClick={draft}>Draft for me</button>}
        </div>
        <div className="instructions-file">
          {found && (
            <span className="meta">
              <code>{found.file}</code>
              {found.readOnly ? ` ${READ_ONLY[found.readOnly]}` : found.text === null && ' Created when you save'}
            </span>
          )}
          {scope === 'folder' && (
            <button className="plain" onClick={() => leave(() => setScope('personal'))}>
              Personal instructions
              <ChevronRightIcon size={14} />
            </button>
          )}
        </div>
        <footer>
          {leaving ? (
            <>
              <span className="meta">Your changes aren't saved.</span>
              <button onClick={() => setLeaving(null)}>Keep editing</button>
              <button
                className="delete"
                onClick={() => {
                  setLeaving(null);
                  leaving.go();
                }}
              >
                Discard
              </button>
            </>
          ) : (
            <>
              <span className="meta" role="status">
                {status}
              </span>
              <button className="primary" disabled={!editable || !changed || saving} onClick={save}>
                Save
              </button>
            </>
          )}
        </footer>
      </div>
    </div>
  );
}
