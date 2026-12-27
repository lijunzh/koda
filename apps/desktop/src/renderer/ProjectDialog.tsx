// The form for a new project: its name and look, what its threads are told, and
// the folder they start in. The main process checks what is sent
// (`main/projects.ts`).
import { useEffect, useId, useState } from 'react';
import type { Project } from '../protocol/types.gen';
import { homeShort } from './BackgroundTasks';
import { CheckIcon, CloseIcon, FolderIcon, PlusIcon } from './Icons';
import { reason } from './jobs';
import { type Looks, LooksPicker, NEW_LOOKS } from './ProjectIcon';
import { byFolder, type ThreadsState } from './threads';
import { useDialog } from './useDialog';

/** How many of the folders worked in last are offered. */
const FOLDERS = 4;

export const MAX_INSTRUCTIONS = 32_768;

export function ProjectDialog({ threads, onClose, onSaved }: { threads: ThreadsState; onClose(): void; onSaved(project: Project): void }) {
  const dialog = useDialog(onClose);
  const [nameId, instructionsId] = [useId(), useId()];
  const [looks, setLooks] = useState<Looks>(NEW_LOOKS);
  const [name, setName] = useState('');
  const [instructions, setInstructions] = useState('');
  // As they were when the form opened, so that none moves under the pointer.
  const [recent] = useState(() => byFolder(threads).flatMap((group) => (group.folder ? [group.folder] : [])).slice(0, FOLDERS));
  const [picked, setPicked] = useState<string | null>(null);
  const [folder, setFolder] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // What was wrong may be right now.
  useEffect(() => setError(null), [name, instructions, folder]);
  const folders = picked && !recent.includes(picked) ? [picked, ...recent] : recent;

  const save = async () => {
    if (!name.trim()) return setError('Give the project a name.');
    if (!folder) return setError('Choose the folder its threads start in.');
    setSaving(true);
    setError(null);
    try {
      const saved = await window.koda.saveProject({ name: name.trim(), instructions, folder, ...looks });
      onClose();
      onSaved(saved);
    } catch (e) {
      setError(reason(e));
      setSaving(false);
    }
  };

  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div ref={dialog} tabIndex={-1} className="job-dialog" role="dialog" aria-modal="true" aria-label="New project" data-testid="project-dialog">
        <header>
          <h1>New project</h1>
          <button className="icon-button" aria-label="Close" onClick={onClose}>
            <CloseIcon />
          </button>
        </header>
        <div className="job-form">
          <div className="field">
            <label htmlFor={nameId}>Name</label>
            <div className="name-field">
              <LooksPicker looks={looks} onLooks={setLooks} />
              <input id={nameId} type="text" autoFocus value={name} maxLength={100} placeholder="Weather app" onChange={(e) => setName(e.target.value)} />
            </div>
          </div>
          <div className="field">
            <label htmlFor={instructionsId}>
              Instructions <span className="optional">optional</span>
            </label>
            <textarea
              id={instructionsId}
              rows={4}
              value={instructions}
              maxLength={MAX_INSTRUCTIONS}
              placeholder="What it is for, and how to work. Every new thread starts with this."
              onChange={(e) => setInstructions(e.target.value)}
            />
          </div>
          <div className="field">
            <span className="field-label">Main folder</span>
            <div className="folder-choice" role="radiogroup" aria-label="Main folder">
              {folders.map((f) => (
                <button key={f} type="button" role="radio" aria-checked={f === folder} onClick={() => setFolder(f)}>
                  <FolderIcon />
                  <span className="folder-path" title={f}>{homeShort(f)}</span>
                  {f === folder && <CheckIcon />}
                </button>
              ))}
              <button
                type="button"
                onClick={() =>
                  void window.koda.pickFolder().then((f) => {
                    if (!f) return;
                    setPicked(f);
                    setFolder(f);
                  })
                }
              >
                <PlusIcon />
                Open folder…
              </button>
            </div>
          </div>
          {error && <p className="problem">{error}</p>}
        </div>
        <footer>
          <button onClick={onClose}>Cancel</button>
          <button className="primary" disabled={saving} onClick={() => void save()}>
            Create project
          </button>
        </footer>
      </div>
    </div>
  );
}
