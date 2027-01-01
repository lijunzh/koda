// A project's page: a box that starts a thread in it, then its threads by what
// they need, as Claude Code's desktop app groups a project's in its Overview;
// and its settings. A thread picked here opens beside the page (`App.tsx`).
import { useEffect, useState } from 'react';
import type { Project, Thread } from '../protocol/types.gen';
import { ProjectFolders } from './PrivateFolders';
import { homeShort } from './BackgroundTasks';
import { call } from './bridge';
import { dropDraft } from './drafts';
import { ChevronDownIcon, ChevronRightIcon, CloseIcon, FolderIcon, MoreIcon } from './Icons';
import { reason } from './jobs';
import { type Entry, MenuButton } from './Menu';
import { NewThread } from './NewThread';
import type { FirstPrompt } from './Pane';
import { MAX_INSTRUCTIONS } from './ProjectDialog';
import { type Looks, LooksPicker, looksOf, ProjectIcon } from './ProjectIcon';
import { ago, type Group, groupOf, mainFolder, plain, threadsIn } from './projects';
import { RenameField } from './RenameField';
import { Switch } from './Settings';
import { useUnread } from './seen';
import { threadEntries, type ThreadMenuDeps } from './threadEntries';
import { type ListedThread, listedPage, type ThreadsState, title } from './threads';

/** How many of its threads are asked for at a time. */
export const PROJECT_THREADS = 100;

export type ProjectTab = 'threads' | 'settings';

const GROUPS: ReadonlyArray<[Group, string]> = [
  ['needsYou', 'Needs you'],
  ['working', 'Working'],
  ['idle', 'Idle'],
];

interface Props {
  project: Project;
  tab: ProjectTab;
  onTab(tab: ProjectTab): void;
  /** The project's menu, as its row in the sidebar has it; `rename` starts changing the name. */
  entries(project: Project, rename: () => void, failed: (e: unknown) => void): Entry[];
  threads: ThreadsState;
  /** What a thread's menu does here. */
  menu: Omit<ThreadMenuDeps, 'onRename' | 'onError'>;
  /** The threads open in panes. */
  openIds: readonly string[];
  /** Goes up when a thread is archived, unarchived or deleted. */
  archiveTick: number;
  /** Goes up when the threads were listed anew, and what the page had added is gone. */
  fresh: number;
  pane: number;
  onOpen(id: string, archived: boolean): void;
  onStarted(thread: Thread, firstPrompt: FirstPrompt): void;
  /** Changes when the cursor is wanted in the box; 0 while it isn't. */
  promptAt: number;
  /** More of its threads, for the list. */
  onThreads(threads: Thread[]): void;
  onClose?(): void;
}

/** The time in a row, kept current. */
function useNow(): number {
  const [now, setNow] = useState(() => Date.now() / 1000);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now() / 1000), 30_000);
    return () => clearInterval(timer);
  }, []);
  return now;
}

function Mark({ thread, unread }: { thread: ListedThread; unread: boolean }) {
  const group = groupOf(thread);
  if (group === 'needsYou') return <span className="mark needs" role="img" aria-label="needs you" />;
  if (group === 'working') return <span className="mark working" role="img" aria-label="working" />;
  if (unread) return <span className="mark unread" role="img" aria-label="new since you last looked" title="New since you last looked" />;
  return <span className="mark idle" aria-hidden />;
}

function Row({ thread, selected, unread, now, entries, renaming, onName, onRenamed, onOpen }: {
  thread: ListedThread;
  selected: boolean;
  unread: boolean;
  now: number;
  entries: Entry[];
  renaming: boolean;
  onName(name: string): Promise<unknown>;
  onRenamed(): void;
  onOpen(beside: boolean): void;
}) {
  const line = thread.summary ? plain(thread.summary.text) : '';
  if (renaming) {
    return (
      <li>
        <RenameField
          label="Thread name"
          name={thread.name ?? ''}
          onName={onName}
          onDone={onRenamed}
        />
      </li>
    );
  }
  return (
    <li className="thread-row project-thread" data-testid="project-thread">
      <button className={selected ? 'selected' : undefined} aria-current={selected ? 'true' : undefined} onClick={(e) => onOpen(e.altKey)}>
        <Mark thread={thread} unread={unread} />
        <span className="project-thread-text">
          <span className="project-thread-title">{title(thread)}</span>
          {line && (
            <span className="project-thread-line" title={line}>
              {line}
            </span>
          )}
        </span>
        <span className="project-thread-time">{ago(thread.updatedAt, now)}</span>
      </button>
      <MenuButton label="Thread actions" entries={entries} className="row-menu" right>
        <MoreIcon />
      </MenuButton>
    </li>
  );
}

function Threads(props: Props) {
  const { project, threads, menu, openIds, archiveTick, fresh, pane, onOpen, onStarted, onThreads, promptAt } = props;
  const [cursor, setCursor] = useState<string | null>(null);
  const [archived, setArchived] = useState<{ threads: ListedThread[]; more: boolean } | null>(null);
  const [folded, setFolded] = useState<ReadonlySet<Group | 'archived'>>(new Set(['archived']));
  const [renaming, setRenaming] = useState<string | null>(null);
  /** Why the threads couldn't be listed, which stays until they are. */
  const [unlisted, setUnlisted] = useState<string | null>(null);
  /** What the last action on a thread said. */
  const [error, setError] = useState<string | null>(null);
  const unread = useUnread();
  const now = useNow();
  const id = project.id;

  const list = (from?: string) =>
    call('thread/list', { projectId: id, limit: PROJECT_THREADS, sortKey: 'updated_at', ...(from ? { cursor: from } : {}) }).then(
      (page) => {
        onThreads(page.data);
        setCursor(page.nextCursor ?? null);
        setUnlisted(null);
      },
      (e: Error) => setUnlisted(e.message),
    );
  useEffect(() => void list(), [id, fresh]);
  useEffect(() => {
    let live = true;
    call('thread/list', { projectId: id, archived: true, limit: PROJECT_THREADS, sortKey: 'updated_at' }).then(
      (page) => live && setArchived({ threads: listedPage(page), more: page.nextCursor != null }),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [id, archiveTick, fresh]);

  const own = threadsIn(threads, id);
  const groups = GROUPS.map(([group, name]) => ({ group, name, threads: own.filter((t) => groupOf(t) === group) }));
  const toggle = (group: Group | 'archived') =>
    setFolded((was) => {
      const next = new Set(was);
      if (!next.delete(group)) next.add(group);
      return next;
    });
  const heading = (group: Group | 'archived', name: string, count: string) => (
    <h2>
      <button aria-expanded={!folded.has(group)} onClick={() => toggle(group)}>
        {name} · {count}
        {folded.has(group) ? <ChevronRightIcon size={14} /> : <ChevronDownIcon size={14} />}
      </button>
    </h2>
  );
  const deps: ThreadMenuDeps = { ...menu, onRename: (thread) => setRenaming(thread.id), onError: setError };
  const folder = mainFolder(project);
  return (
    <div className="page-body project-body">
      <div className="project-column">
        <NewThread
          pane={pane}
          threads={threads}
          project={{ id, name: project.name, folder, promptAt }}
          onStarted={onStarted}
          onResume={onOpen}
        />
        {unlisted && <p className="problem">{unlisted}</p>}
        {error && <p className="problem">{error}</p>}
        {groups.map(
          ({ group, name, threads: list }) =>
            list.length > 0 && (
              <section key={group} data-testid={`group-${group}`}>
                {heading(group, name, String(list.length))}
                {!folded.has(group) && (
                  <ul>
                    {list.map((thread) => (
                      <Row
                        key={thread.id}
                        thread={thread}
                        selected={openIds.includes(thread.id)}
                        unread={unread.has(thread.id)}
                        now={now}
                        entries={threadEntries(thread, deps)}
                        renaming={renaming === thread.id}
                        onName={(name) => {
                          setError(null);
                          return call('thread/name/set', { threadId: thread.id, name }).catch((e: unknown) => setError(reason(e)));
                        }}
                        onRenamed={() => setRenaming(null)}
                        onOpen={(beside) => (beside ? menu.onOpen(thread.id, true) : onOpen(thread.id, false))}
                      />
                    ))}
                  </ul>
                )}
              </section>
            ),
        )}
        {cursor && (
          <button className="more" onClick={() => void list(cursor)}>
            Show more
          </button>
        )}
        {archived && archived.threads.length > 0 && (
          <section data-testid="group-archived">
            {heading('archived', 'Archived', `${archived.threads.length}${archived.more ? '+' : ''}`)}
            {!folded.has('archived') && (
              <ul>
                {archived.threads.map((thread) => (
                  <li key={thread.id} className="thread-row project-thread archived">
                    <button className={openIds.includes(thread.id) ? 'selected' : undefined} onClick={() => onOpen(thread.id, true)}>
                      <span className="mark idle" aria-hidden />
                      <span className="project-thread-text">
                        <span className="project-thread-title">{title(thread)}</span>
                      </span>
                      <span className="project-thread-time">{ago(thread.updatedAt, now)}</span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>
        )}
        {own.length === 0 && archived?.threads.length === 0 && <p className="empty">No threads yet. Start one above, or move one here from its menu.</p>}
      </div>
    </div>
  );
}

interface SettingsProps {
  project: Project;
  /** The instructions being written, if they are; kept while the other tab shows. */
  editing: string | null;
  setEditing(text: string | null): void;
  onDelete(): void;
}

/** What of `looks` isn't as it was: the rest may be another client's by now. */
const changed = (was: Looks, looks: Looks): Partial<Looks> => ({
  ...(looks.icon === was.icon ? {} : { icon: looks.icon }),
  ...(looks.color === was.color ? {} : { color: looks.color }),
});

function Settings({ project, editing, setEditing, onDelete }: SettingsProps) {
  const [name, setName] = useState(project.name);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  // Another client may rename it.
  useEffect(() => setName(project.name), [project.name]);
  const save = (change: object) => {
    setError(null);
    return window.koda.saveProject({ id: project.id, ...change }).then(
      () => true,
      (e: unknown) => (setError(reason(e)), false),
    );
  };
  const rename = () => {
    if (!name.trim()) setName(project.name);
    else if (name.trim() !== project.name) void save({ name: name.trim() });
  };
  const folder = mainFolder(project);
  return (
    <div className="page-body project-body">
      <div className="project-column project-settings">
        {error && <p className="problem">{error}</p>}
        <section className="setting-row">
          <div>
            <h2>Name and icon</h2>
            <p className="meta">Click the icon to change its picture and color.</p>
          </div>
          <div className="name-field">
            <LooksPicker looks={looksOf(project)} onLooks={(looks) => void save(changed(looksOf(project), looks))} />
            <input
              type="text"
              aria-label="Name"
              value={name}
              maxLength={100}
              onChange={(e) => setName(e.target.value)}
              onBlur={rename}
              onKeyDown={(e) => e.key === 'Enter' && !e.nativeEvent.isComposing && e.currentTarget.blur()}
            />
          </div>
        </section>
        <section>
          <div className="setting-head">
            <h2>Instructions</h2>
            <p className="meta">What the project is for, and how to work. New threads start with them.</p>
            {editing === null && <button onClick={() => setEditing(project.instructions ?? '')}>Edit</button>}
          </div>
          {editing === null ? (
            <div className="setting-card instructions-text">{project.instructions ?? <span className="meta">None yet.</span>}</div>
          ) : (
            <>
              <textarea
                aria-label="Instructions"
                autoFocus
                rows={8}
                value={editing}
                readOnly={saving}
                maxLength={MAX_INSTRUCTIONS}
                onChange={(e) => setEditing(e.target.value)}
              />
              <div className="actions">
                <button
                  className="primary"
                  disabled={saving}
                  onClick={() => {
                    setSaving(true);
                    void save({ instructions: editing }).then((saved) => {
                      setSaving(false);
                      if (saved) setEditing(null);
                    });
                  }}
                >
                  Save
                </button>
                <button onClick={() => setEditing(null)}>Cancel</button>
              </div>
            </>
          )}
        </section>
        <section>
          <div className="setting-head">
            <h2>Main folder</h2>
            <p className="meta">New threads start here. The others stay where they are.</p>
            <button onClick={() => void window.koda.pickFolder().then((f) => (f && f !== folder ? save({ folder: f }) : null))}>Change…</button>
          </div>
          <div className="setting-card folder-row">
            <FolderIcon />
            <span className="folder-path">{folder ? homeShort(folder) : 'None'}</span>
          </div>
        </section>
        <ProjectFolders id={project.id} />
        <section className="setting-row">
          <div>
            <h2>Let other projects read this one</h2>
            <p className="meta">Koda can then search and read these threads from any thread. Off, only this project’s threads can.</p>
          </div>
          <Switch label="Let other projects read this one" on={project.openToOthers ?? false} onToggle={(openToOthers) => void save({ openToOthers })} />
        </section>
        <section className="setting-row">
          <div>
            <h2>Delete project</h2>
            <p className="meta">Its threads stay, and are listed by folder again.</p>
          </div>
          <button className="delete" onClick={onDelete}>
            Delete…
          </button>
        </section>
      </div>
    </div>
  );
}

/** Instructions being written, by project, for when its page shows again. */
const unsaved = new Map<string, string>();

/** Remove project `id`, once the user says so, with what was being written for it. */
export async function removeProject(id: string): Promise<void> {
  if (!(await window.koda.deleteProject(id))) return;
  unsaved.delete(id);
  dropDraft(`project:${id}`);
}

export function ProjectPage(props: Props) {
  const { project, tab, onTab, entries, onClose } = props;
  const [editing, setEditing] = useState<string | null>(() => unsaved.get(project.id) ?? null);
  const edit = (text: string | null) => {
    if (text === null) unsaved.delete(project.id);
    else unsaved.set(project.id, text);
    setEditing(text);
  };
  const [error, setError] = useState<string | null>(null);
  const failed = (e: unknown) => setError(reason(e));
  return (
    <main className="thread-view" data-testid="project-page">
      <header className="page-header project-header">
        <ProjectIcon looks={looksOf(project)} />
        <h1>{project.name}</h1>
        <MenuButton label="Project actions" entries={entries(project, () => onTab('settings'), failed)} className="icon-button">
          <MoreIcon />
        </MenuButton>
        <div className="project-tabs" role="tablist" aria-label="Project">
          <button role="tab" aria-selected={tab === 'threads'} onClick={() => onTab('threads')}>
            Threads
          </button>
          <button role="tab" aria-selected={tab === 'settings'} onClick={() => onTab('settings')}>
            Settings
          </button>
        </div>
        <span className="spacer" />
        {onClose && (
          <button className="close-pane icon-button" aria-label="Close pane" onClick={onClose}>
            <CloseIcon />
          </button>
        )}
      </header>
      {error && <p className="problem project-problem">{error}</p>}
      {/* Kept while the settings show, with what is picked and attached in its box. */}
      <div style={{ display: tab === 'threads' ? 'contents' : 'none' }}>
        <Threads {...props} />
      </div>
      {tab === 'settings' && (
        <Settings project={project} editing={editing} setEditing={edit} onDelete={() => void removeProject(project.id).catch(failed)} />
      )}
    </main>
  );
}
