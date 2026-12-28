// The folders closed to threads: in Settings to every thread, and on a
// project's page what its own may read of them. A change holds from a thread's
// next step on.
import { type ReactNode, useEffect, useRef, useState } from 'react';
import type { FolderAccess } from '../protocol/types.gen';
import type { PrivateFolder, ProjectFolder, ProjectFolders as Folders } from '../main/private-folders';
import { homeShort } from './BackgroundTasks';
import { Choice } from './Choice';
import { CloseIcon, FileIcon, FolderIcon } from './Icons';

const ASK = { value: 'ask', label: 'Ask me' } as const;
const NEVER = { value: 'deny', label: 'Never' } as const;
const OPEN = { value: 'open', label: 'Open' } as const;

/** `load`'s answer, and what runs an action that answers with it anew. */
function useAnswer<T>(load: () => Promise<T>, key: string): [T | null, string | null, (action: () => Promise<T>) => void] {
  const [answer, setAnswer] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const asked = useRef(0);
  const run = (action: () => Promise<T>) => {
    setError(null);
    const at = ++asked.current;
    action().then(
      // A later action's answer is newer.
      (answer) => at === asked.current && setAnswer(answer),
      (e: unknown) => setError(e instanceof Error ? e.message : String(e)),
    );
  };
  // Again only for another `key`.
  useEffect(() => run(load), [key]);
  return [answer, error, run];
}

function Row({ path, file, note, children }: { path: string; file: boolean; note?: string; children: ReactNode }) {
  return (
    <li>
      {file ? <FileIcon size={16} /> : <FolderIcon size={16} />}
      <span className="private-path">
        <span title={path}>{homeShort(path)}</span>
        {note && <span className="meta">{note}</span>}
      </span>
      {children}
    </li>
  );
}

/** Who opens a folder of the user's list. */
export function openedBy(projects: readonly string[]): string | undefined {
  if (!projects.length) return undefined;
  const last = projects[projects.length - 1];
  return projects.length === 1 ? `${last} opens it` : `${projects.slice(0, -1).join(', ')} and ${last} open it`;
}

/** Why a folder is what it is to a project's threads. */
export function projectNote({ access, usual, forGood }: ProjectFolder): string {
  if (forGood) return 'Closed for good in Settings, so no project opens it';
  if (access === usual) return 'As in Settings';
  return access === 'open' ? 'Open here only' : usual === 'open' ? 'Closed here only' : 'Closed for good here';
}

/** Settings › Private folders. */
export function PrivateFolders() {
  const [folders, error, run] = useAnswer<PrivateFolder[]>(() => window.koda.privateFolders(), '');
  return (
    <section>
      <div className="setting-head">
        <div>
          <h2>Private folders</h2>
          <p className="meta">Closed to every thread. A project can open one for its own threads, in its settings.</p>
        </div>
        <button onClick={() => run(() => window.koda.addPrivateFolder())}>Add folder…</button>
      </div>
      {folders && folders.length > 0 && (
        <ul className="private-folders" data-testid="private-folders">
          {folders.map(({ path, file, access, within, openedBy: projects }) => (
            <Row key={path} path={path} file={file} note={openedBy(projects)}>
              {within || access === 'open' ? (
                <span className="meta">{within ? 'Never, as the folder it is in' : 'Open, inside a closed one'}</span>
              ) : (
                <Choice label={homeShort(path)} value={access} choices={[ASK, NEVER]} onPick={(to: FolderAccess) => run(() => window.koda.setPrivateFolder({ path, access: to }))} />
              )}
              <button className="icon-button" aria-label={`Remove ${homeShort(path)}`} onClick={() => run(() => window.koda.setPrivateFolder({ path, access: null }))}>
                <CloseIcon />
              </button>
            </Row>
          ))}
        </ul>
      )}
      {folders?.length === 0 && <p className="meta">None yet: a thread can read any file you can.</p>}
      {error && (
        <p className="problem" role="alert">
          {error}
        </p>
      )}
      <dl className="private-legend meta">
        <div>
          <dt>Ask me:</dt> <dd>closed, but a thread can ask to read a file in it.</dd>
        </div>
        <div>
          <dt>Never:</dt> <dd>closed to every project, and nobody asks.</dd>
        </div>
      </dl>
      <p className="meta">This keeps out Koda’s own file tools and commands, not everything. Git history, other threads, copies, MCP servers, and a command you approve, such as one for Docker, can still show what is in a private folder.</p>
    </section>
  );
}

/** The section on a project's page. */
export function ProjectFolders({ id }: { id: string }) {
  const [answer, error, run] = useAnswer<Folders>(() => window.koda.projectFolders(id), id);
  const { folders, repositories } = answer ?? { folders: [], repositories: [] };
  return (
    <section>
      <div className="setting-head">
        <div>
          <h2>Private folders</h2>
          <p className="meta">What this project’s threads may read of the folders you keep private. It holds from their next step on.</p>
        </div>
        <button onClick={() => run(() => window.koda.addProjectFolder(id))}>Add folder…</button>
      </div>
      {folders.length > 0 && (
        <ul className="private-folders" data-testid="project-folders">
          {folders.map((folder) => (
            <Row key={folder.path} path={folder.path} file={folder.file} note={projectNote(folder)}>
              {folder.forGood ? (
                <span className="meta">Never</span>
              ) : (
                <Choice
                  label={homeShort(folder.path)}
                  value={folder.access}
                  choices={[OPEN, ASK, NEVER]}
                  onPick={(access: FolderAccess) => run(() => window.koda.setProjectFolder({ projectId: id, path: folder.path, access }))}
                />
              )}
            </Row>
          ))}
        </ul>
      )}
      {answer && folders.length === 0 && <div className="setting-card meta">None yet.</div>}
      {repositories.length > 0 && (
        <p className="meta">
          Git can’t be used in {repositories.map(homeShort).join(' or ')} while one of its folders is closed, since its history holds every file.
        </p>
      )}
      {error && (
        <p className="problem" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
