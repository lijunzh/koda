// The session folder's instruction file in a window, as Claude Code's
// desktop app opens it from the Environment card: the text to edit, the
// file's name, Draft for me while there is none, and the user's own
// instructions, which go with every folder, a click away.
import { useEffect, useRef, useState } from 'react';
import { CloseIcon, BackIcon, ChevronRightIcon } from './Icons';
import { folderName } from './sessions';

type Scope = 'folder' | 'personal';

interface Props {
  sessionId: string;
  /** The session's folder. */
  folder: string;
  /** Have the model draft the file, as `/init`; why it can't, or null once it has started. */
  onDraft(): string | null;
  /** The file was written. */
  onSaved(): void;
  onClose(): void;
}

const READ_ONLY = { binary: "This file isn't text.", tooLarge: 'This file is too large to edit here.' };

/**
 * Text not saved yet, by folder (or `personal`), with what the file said
 * when it was written. Kept in the page's storage: a shortcut, a click on a
 * notification or the app closing takes the window away without its question.
 */
interface Unsaved {
  text: string;
  base: string | null;
}
const KEY = 'koda.instructions';

function unsavedTexts(): Record<string, Unsaved> {
  try {
    return (JSON.parse(localStorage.getItem(KEY) ?? '{}') ?? {}) as Record<string, Unsaved>;
  } catch {
    return {};
  }
}

function keepUnsaved(of: string, unsaved: Unsaved | null) {
  const { [of]: _, ...rest } = unsavedTexts();
  try {
    localStorage.setItem(KEY, JSON.stringify(unsaved ? { ...rest, [of]: unsaved } : rest));
  } catch {
    // Storage is full or unavailable: the text holds while the window is open.
  }
}

/** The file's text as the box holds it: a text box has no `\r\n`. */
const inBox = (text: string | null) => (text ?? '').replaceAll('\r\n', '\n');

/** The text not saved yet; none, and forgotten, when the file says just that by now. */
function unsavedOver(of: string, now: string | null): Unsaved | undefined {
  const kept = unsavedTexts()[of];
  if (kept?.text !== inBox(now)) return kept;
  keepUnsaved(of, null);
  return undefined;
}

const changedOnDisk = (file: string) => `${file} changed on disk since you wrote this. Saving replaces what it says now.`;

const message = (e: Error) => e.message.replace(/^.*refused: /, '');

export function InstructionsDialog({ sessionId, folder, onDraft, onSaved, onClose }: Props) {
  const [scope, setScope] = useState<Scope>('folder');
  const [found, setFound] = useState<Awaited<ReturnType<typeof window.koda.instructions>> | null>(null);
  const [text, setText] = useState('');
  /** What the file said when the text in the box was begun. */
  const [base, setBase] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  /** What to do once the unsaved text is let go. */
  const [leaving, setLeaving] = useState<{ go(): void } | null>(null);
  const [saving, setSaving] = useState(false);
  const of = scope === 'personal' ? 'personal' : folder;
  const dialog = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let live = true;
    setFound(null);
    setText('');
    setStatus(null);
    window.koda.instructions({ sessionId, scope }).then(
      (file) => {
        if (!live) return;
        setFound(file);
        const kept = unsavedOver(of, file.text);
        setText(kept?.text ?? inBox(file.text));
        setBase(kept ? kept.base : file.text);
        if (kept) setStatus("Your text from before is back. It isn't saved yet.");
      },
      (e: Error) => live && setStatus(message(e)),
    );
    return () => {
      live = false;
    };
  }, [sessionId, scope, of]);
  useEffect(() => dialog.current?.focus(), []);

  const changed = found !== null && text !== inBox(found.text);
  // Said for as long as it is so: a save would undo what someone else wrote.
  const stale = changed && base !== found.text;
  const edit = (next: string) => {
    if (!found) return;
    setText(next);
    setStatus(null);
    const asFile = next === inBox(found.text);
    if (asFile) setBase(found.text);
    // During a save, what the file said is on its way out.
    keepUnsaved(of, asFile && !saving ? null : { text: next, base });
  };
  const editable = found !== null && found.readOnly === null;
  const shownScope = useRef(scope);
  shownScope.current = scope;
  const inTheBox = useRef(text);
  inTheBox.current = text;
  /** Go on with `go`, asking first when there is text it would lose. */
  const leave = (go: () => void) => (changed ? setLeaving({ go }) : go());
  const save = () => {
    if (!editable || !changed || saving) return;
    setSaving(true);
    // A file written with `\r\n` throughout keeps it.
    const crlf = found.text?.includes('\n') && !/(^|[^\r])\n/.test(found.text);
    const next = crlf ? text.replaceAll('\n', '\r\n') : text;
    window.koda
      .saveInstructions({ sessionId, scope, file: found.file, text: next, base: found.text })
      .then(async (saved) => {
        if (!saved) {
          // What it says now is what the next save replaces.
          const now = await window.koda.instructions({ sessionId, scope });
          unsavedOver(of, now.text);
          if (shownScope.current !== scope) return;
          setFound(now);
          if (inBox(now.text) === inTheBox.current) setBase(now.text);
          // The warning is where the question was.
          setLeaving(null);
          return;
        }
        // Typed while it was being written: that isn't saved yet.
        const kept = unsavedTexts()[of];
        keepUnsaved(of, kept && kept.text !== text ? { text: kept.text, base: next } : null);
        onSaved();
        if (shownScope.current !== scope) return;
        setFound({ ...found, text: next });
        setBase(next);
        setLeaving(null);
        setStatus('Saved. Koda reads it from its next turn.');
      })
      .catch((e: Error) => setStatus(message(e)))
      .finally(() => setSaving(false));
  };
  const draft = () => {
    const refused = onDraft();
    if (refused) return setStatus(refused);
    keepUnsaved(of, null);
    onClose();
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
        if (e.repeat) return;
        // The question hides the warning: that first, then a save.
        if (leaving) setLeaving(null);
        if (!leaving || !stale) save();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  const title = scope === 'folder' ? `Instructions for ${folderName(folder)}` : 'Personal instructions';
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
            onChange={(e) => edit(e.target.value)}
          />
          {scope === 'folder' && found?.text === null && !text.trim() && <button onClick={draft}>Draft for me</button>}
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
                  keepUnsaved(of, null);
                  setText(inBox(found?.text ?? null));
                  setBase(found?.text ?? null);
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
                {stale ? changedOnDisk(found.file) : status}
              </span>
              <button className="primary" disabled={!editable || !changed || saving}
                // Not a double click's second: the first may have been refused, with a warning to read.
                onClick={(e) => e.detail <= 1 && save()}
              >
                Save
              </button>
            </>
          )}
        </footer>
      </div>
    </div>
  );
}
