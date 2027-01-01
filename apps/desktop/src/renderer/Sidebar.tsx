// The thread list, as Claude Code's desktop app has it: New thread and
// Search at the top; every folder's threads, the most recently active
// first; a mark on a thread that is working or waiting for you; and a "…"
// menu on each (also on a right-click) to open it beside another, rename,
// fork, archive or delete it. Option-click opens a thread in split view.
// "Archived" shows the threads put away, to read, unarchive or delete.
// The projects come first, each with a mark for what its threads need; their
// threads are on the project's page (`ProjectPage.tsx`).
// Search narrows the list by title as you type and, under those, lists the
// threads in which the text was said (`search.ts`).
import { type KeyboardEvent as ReactKeyboardEvent, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { Project, Thread } from '../protocol/types.gen';
import { call } from './bridge';
import { onAppAction } from './appActions';
import { ArchiveIcon, ClockIcon, GearIcon, MoreIcon, PlusIcon, SearchIcon } from './Icons';
import { useJobsState, useOpenJob, reason } from './jobs';
import { type Entry, MenuButton, MenuList } from './Menu';
import { answered, asking, emptyLine, failed as searchFailed, type Found, IDLE, marked, SEARCH_DELAY_MS, SEARCH_LIMIT, type SearchState, searchTerm, unshown } from './search';
import { looksOf, ProjectIcon } from './ProjectIcon';
import { markOf, moveBefore, threadsIn } from './projects';
import { RenameField } from './RenameField';
import { JobMark } from './ScheduledPage';
import { useUnread } from './seen';
import { threadEntries } from './threadEntries';
import { byFolder, folderName, type ListedThread, listedPage, type ThreadsState, statusLabel, title } from './threads';

/** How many archived threads the list asks for: the most recent ones. */
const ARCHIVED_SHOWN = 100;

interface Props {
  threads: ThreadsState;
  /** The threads open in panes, and the one in the focused pane. */
  openIds: string[];
  selectedId: string | null;
  /** Whether another pane fits. */
  canSplit: boolean;
  /** Open a thread; `beside`, in a new pane (Claude Code's split view). */
  onOpen(id: string, beside: boolean): void;
  /** Open a thread the server just made (a fork). */
  onOpenThread(thread: Thread): void;
  /** Open an archived thread, to read. */
  onOpenArchived(id: string): void;
  /** Open a thread search found, at what matched: `beside`, in a new pane; an `archived` one, to read. */
  onOpenFound(found: Found, how: { beside: boolean; archived: boolean }): void;
  /** Goes up when a thread is archived, unarchived or deleted. */
  archiveTick: number;
  /** What the focused pane shows (`placeOf` in `App.tsx`). */
  page: string | null;
  /** Show the scheduled jobs. */
  onScheduled(): void;
  /** The projects in the user's order; null until they were listed. */
  projects: readonly Project[] | null;
  onOpenProject(id: string): void;
  onNewProject(): void;
  /** What a project's menu offers; `rename` starts changing its name in the list. */
  projectEntries(project: Project, rename: () => void, failed: (e: unknown) => void): Entry[];
  /** Put project `id` before `before`, or last. */
  onMoveProject(id: string, before: string | null): void;
  onNew(): void;
  onMore(): void;
  onSettings(): void;
  /** The server's version while connected; `null` while reconnecting. */
  connectedTo: string | null;
  /** Hidden with Cmd+B: it keeps its search and scroll for when it's back. */
  hidden: boolean;
}

interface OpenMenu {
  /** The thread or project whose "…" opened it, and that button; neither for a right-click. */
  owner?: string;
  button?: HTMLElement;
  label: string;
  entries: Entry[];
  x: number;
  y: number;
}

/** The "…" of a row, which opens the row's menu under it, or closes it. */
function RowMenu({ owner, label, open, entries, onMenu }: { owner: string; label: string; open: boolean; entries(): Entry[]; onMenu(menu: OpenMenu | null): void }) {
  // A press closes the menu that is open; when it was this one, the click after it doesn't open it again.
  const wasOpen = useRef(false);
  return (
    <span className="menu-anchor">
      <button
        className="row-menu"
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        title={label}
        onMouseDown={() => (wasOpen.current = open)}
        onClick={(e) => {
          const button = e.currentTarget;
          const { left, bottom } = button.getBoundingClientRect();
          onMenu(wasOpen.current ? null : { owner, button, label, entries: entries(), x: left, y: bottom + 4 });
          wasOpen.current = false;
        }}
      >
        <MoreIcon />
      </button>
    </span>
  );
}

export function Sidebar({ threads, openIds, selectedId, canSplit, onOpen, onOpenThread, onOpenArchived, onOpenFound, archiveTick, page, onScheduled, projects, onOpenProject, onNewProject, projectEntries, onMoveProject, onNew, onMore, onSettings, connectedTo, hidden }: Props) {
  const [query, setQuery] = useState<string | null>(null);
  // `/resume` alone opens the search, where any thread can be found.
  useEffect(() => onAppAction((action) => action === 'search' && setQuery('')), []);
  // The thread or the project whose name is being changed.
  const [renaming, setRenaming] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  // A thread's or a project's menu, under its "…" or at the pointer for a
  // right-click: over the list, which would cut off what opens beside it.
  const [menu, setMenu] = useState<OpenMenu | null>(null);
  const menuAt = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    const outside = (e: MouseEvent) => {
      if (!menuAt.current?.contains(e.target as Node)) close();
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      close();
      menu.button?.focus();
    };
    window.addEventListener('mousedown', outside);
    window.addEventListener('keydown', onKey);
    window.addEventListener('blur', close);
    return () => {
      window.removeEventListener('mousedown', outside);
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('blur', close);
    };
  }, [menu]);

  // The project being dragged, and the one it would go before (null: last).
  const [dragged, setDrag] = useState<{ id: string; before?: string | null } | null>(null);
  // One removed meanwhile isn't dragged any more: its row never hears the end.
  const drag = dragged && projects?.some((p) => p.id === dragged.id) ? dragged : null;
  const projectList = useRef<HTMLUListElement>(null);
  const focusProject = (id: string | undefined) =>
    id !== undefined && projectList.current?.querySelector<HTMLElement>(`[data-project="${CSS.escape(id)}"]`)?.focus();
  // One moved with the keys keeps them: its row, put elsewhere, lost them.
  const keyed = useRef<string | null>(null);
  useLayoutEffect(() => {
    if (keyed.current) focusProject(keyed.current);
    keyed.current = null;
  }, [projects]);
  /** The arrows go through the projects, and with Shift take the project along, as in Claude Code's agent view. */
  const projectKey = (e: ReactKeyboardEvent, id: string) => {
    if ((e.key !== 'ArrowUp' && e.key !== 'ArrowDown') || e.metaKey || e.ctrlKey || e.altKey || !projects) return;
    e.preventDefault();
    const step = e.key === 'ArrowUp' ? -1 : 1;
    if (!e.shiftKey) return void focusProject(projects[projects.findIndex((p) => p.id === id) + step]?.id);
    const before = moveBefore(projects, id, step);
    if (before === undefined) return;
    keyed.current = id;
    onMoveProject(id, before);
  };

  // Near the window's bottom it moves up, to show whole.
  useLayoutEffect(() => {
    const list = menuAt.current?.firstElementChild as HTMLElement | null;
    if (!menu || !list) return;
    const over = list.getBoundingClientRect().bottom + 8 - window.innerHeight;
    if (over > 0) list.style.top = `${Math.max(8, menu.y - over)}px`;
    // It stands after the list: from a "…" the keys go to it, and Esc takes them back.
    if (menu.button) list.querySelector('button')?.focus({ focusVisible: false } as FocusOptions);
  }, [menu]);

  // The Archived list, asked for while it shows and again when it changes.
  const [archivedShown, setArchivedShown] = useState(false);
  const [archived, setArchived] = useState<ListedThread[] | null>(null);
  useEffect(() => {
    if (!archivedShown) return;
    let current = true;
    call('thread/list', { archived: true, limit: ARCHIVED_SHOWN, sortKey: 'updated_at' }).then(
      (page) => current && setArchived(listedPage(page)),
      (e: Error) => current && setError(e.message),
    );
    return () => {
      current = false;
    };
  }, [archivedShown, archiveTick]);

  const wanted = query?.trim().toLowerCase() ?? '';
  const failed = (e: unknown) => setError(reason(e));
  /** Do something to a thread: what the last one said goes, and a failure says why. */
  const run = (action: Promise<unknown>) => {
    setError(null);
    return action.catch(failed);
  };

  // What was said in threads, asked for once the typing rests; with the
  // Archived list showing, in the archive. Each change of the query starts
  // over, and an answer to an earlier one is dropped (`answered`).
  const term = searchTerm(query);
  const [search, setSearch] = useState<SearchState>(IDLE);
  useEffect(() => {
    const asked = term ? { term, archived: archivedShown } : null;
    setSearch(asking(asked));
    if (!asked) return;
    const timer = setTimeout(() => {
      call('thread/search', {
        searchTerm: asked.term,
        limit: SEARCH_LIMIT,
        sortKey: 'updated_at',
        ...(asked.archived ? { archived: true } : {}),
      }).then(
        (answer) => setSearch((state) => answered(state, asked, answer)),
        (e: Error) => setSearch((state) => searchFailed(state, asked, e.message)),
      );
    }, SEARCH_DELAY_MS);
    return () => clearTimeout(timer);
  }, [term, archivedShown, archiveTick]);
  const archivedEntries = (thread: ListedThread): Entry[] => [
    { type: 'item', id: 'open', label: 'Open', onPick: () => onOpenArchived(thread.id) },
    {
      type: 'item',
      id: 'unarchive',
      label: 'Unarchive',
      onPick: () => void run(call('thread/unarchive', { threadId: thread.id })),
    },
    { type: 'separator' },
    { type: 'item', id: 'delete', label: 'Delete', danger: true, onPick: () => void run(window.koda.deleteThread(thread.id)) },
  ];
  // A project's threads are on its page; a search looks through them too.
  const known = new Set(projects?.map((p) => p.id));
  const groups = byFolder(threads, (thread) => Boolean(wanted) || !thread.projectId || !known.has(thread.projectId))
    .map((group) => ({
      ...group,
      threads: wanted ? group.threads.filter((s) => title(s).toLowerCase().includes(wanted)) : group.threads,
    }))
    .filter((group) => group.threads.length);
  const archivedMatches = (archived ?? []).filter((s) => !wanted || title(s).toLowerCase().includes(wanted));
  // "In conversations": not the threads the title filter shows already.
  const titleMatches = archivedShown ? archivedMatches : groups.flatMap((group) => group.threads);
  const results = unshown(search.found, new Set(titleMatches.map((s) => s.id)));
  const empty = emptyLine(query, titleMatches.length, results.length, search);
  const conversations = term !== null && (
    <>
      {search.waiting && (
        <p className="empty searching" data-testid="searching">
          Searching…
        </p>
      )}
      {search.error && <p className="problem empty">{search.error}</p>}
      {results.length > 0 && (
        <section className="group" data-testid="content-results">
          <h2>In conversations</h2>
          <ul>
            {results.map((found) => (
              <li key={found.thread.id} className="thread-row">
                <button
                  className={found.thread.id === selectedId ? 'thread found selected' : 'thread found'}
                  title={found.thread.cwd ?? undefined}
                  onClick={(e) => onOpenFound(found, { beside: e.altKey && !archivedShown, archived: archivedShown })}
                >
                  <span className="found-head">
                    <span className="thread-title">{title(found.thread)}</span>
                    <span className="thread-folder">{folderName(found.thread.cwd ?? null)}</span>
                  </span>
                  <span className="snippet">
                    {marked(found.snippet, term).map((part, i) => (part.hit ? <mark key={i}>{part.text}</mark> : part.text))}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
    </>
  );

  const unread = useUnread();
  // One row for each job whose runs are threads of their own, not one a run, as
  // Claude Code's list has its scheduled tasks; a job that comes back to a
  // thread shows on that thread.
  const jobs = useJobsState();
  const openJob = useOpenJob();
  const ran = [...(jobs?.jobs.values() ?? [])].filter(
    (job) => !job.threadId && jobs?.runs.get(job.id)?.some((run) => run.threadId) && (!wanted || job.name.toLowerCase().includes(wanted)),
  );
  const scheduled = new Set([...(jobs?.jobs.values() ?? [])].flatMap((job) => (job.threadId && job.status === 'active' ? [job.threadId] : [])));
  const entriesFor = (thread: ListedThread): Entry[] =>
    threadEntries(thread, {
      projects,
      canSplit: (t) => canSplit && !openIds.includes(t.id),
      onOpen,
      onOpenThread,
      onRename: (t) => setRenaming(t.id),
      onError: setError,
    });

  return (
    <nav className="sidebar" aria-label="Threads" hidden={hidden}>
      <div className="sidebar-top">
        <button className="side-action" onClick={onNew}>
          <PlusIcon />
          New thread
        </button>
        {query === null ? (
          <button className="side-action" onClick={() => setQuery('')}>
            <SearchIcon />
            Search
          </button>
        ) : (
          <input
            className="search-input"
            aria-label="Search threads"
            placeholder="Search threads"
            autoFocus
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => e.key === 'Escape' && setQuery(null)}
            onBlur={() => !query && setQuery(null)}
          />
        )}
        <button className="side-action" aria-current={page === 'page:scheduled' || page?.startsWith('page:job:') ? 'page' : undefined} onClick={onScheduled}>
          <ClockIcon />
          Scheduled
        </button>
        <button className="side-action" aria-pressed={archivedShown} onClick={() => setArchivedShown((shown) => !shown)}>
          <ArchiveIcon />
          Archived
        </button>
      </div>
      {archivedShown && (
        <div className="groups" data-testid="archived-list">
          {error && <p className="problem empty">{error}</p>}
          <section className="group">
            <h2>Archived</h2>
            {archived && archived.length === 0 && <p className="empty">No archived threads.</p>}
            {archived && archived.length > 0 && wanted && empty && <p className="empty">{empty}</p>}
            <ul>
              {archivedMatches.map((thread) => (
                <li key={thread.id} className="thread-row">
                  <button
                    className={thread.id === selectedId ? 'thread selected' : 'thread'}
                    title={thread.cwd ?? undefined}
                    onClick={() => onOpenArchived(thread.id)}
                  >
                    <span className="thread-title">{title(thread)}</span>
                    <span className="thread-folder">{folderName(thread.cwd)}</span>
                  </button>
                  <MenuButton label="Thread actions" entries={archivedEntries(thread)} className="row-menu" right>
                    <MoreIcon />
                  </MenuButton>
                </li>
              ))}
            </ul>
          </section>
          {conversations}
        </div>
      )}
      <div className="groups" hidden={archivedShown}>
        {error && <p className="problem empty">{error}</p>}
        {projects && !wanted && (
          <section className="group" data-testid="projects">
            <h2 className="projects-heading">
              Projects
              <button className="icon-button" aria-label="New project" title="New project" onClick={onNewProject}>
                <PlusIcon />
              </button>
            </h2>
            <ul
              ref={projectList}
              onDragOver={(e) => {
                if (!drag || !e.dataTransfer.types.includes('application/x-koda-project')) return;
                e.preventDefault();
                e.dataTransfer.dropEffect = 'move';
                // Before the first row whose middle is under the pointer.
                const rows = [...projectList.current!.querySelectorAll<HTMLElement>('[data-project]')];
                const next = rows.find((row) => {
                  const { top, height } = row.getBoundingClientRect();
                  return e.clientY < top + height / 2;
                });
                const before = next?.dataset.project ?? null;
                if (before !== drag.before) setDrag({ ...drag, before });
              }}
              onDragLeave={(e) => {
                if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDrag((d) => d && { id: d.id });
              }}
              onDrop={(e) => {
                if (!drag) return;
                e.preventDefault();
                // Before itself, or before the one after it, it stays.
                const after = projects[projects.findIndex((p) => p.id === drag.id) + 1]?.id ?? null;
                if (drag.before !== undefined && drag.before !== drag.id && drag.before !== after) onMoveProject(drag.id, drag.before);
                setDrag(null);
              }}
              className={drag?.before === null ? 'drop-last' : undefined}
            >
              {projects.map((project) => {
                if (renaming === project.id) {
                  return (
                    <li key={project.id}>
                      <RenameField
                        label="Project name"
                        name={project.name}
                        onName={(name) => window.koda.saveProject({ id: project.id, name }).catch(failed)}
                        onDone={() => setRenaming(null)}
                      />
                    </li>
                  );
                }
                const mark = markOf(threadsIn(threads, project.id), unread);
                // A thread of it opens beside its page: the project is still where the user is.
                const here = page === `page:project:${project.id}` || (selectedId !== null && threads.byId.get(selectedId)?.projectId === project.id);
                const entries = projectEntries(project, () => setRenaming(project.id), failed);
                return (
                  <li key={project.id} className={drag?.before === project.id ? 'thread-row drop-before' : 'thread-row'}>
                    <button
                      className={here ? 'thread project selected' : 'thread project'}
                      aria-current={here ? 'page' : undefined}
                      data-project={project.id}
                      draggable
                      onDragStart={(e) => {
                        e.dataTransfer.setData('application/x-koda-project', project.id);
                        e.dataTransfer.effectAllowed = 'move';
                        setDrag({ id: project.id });
                      }}
                      onDragEnd={() => setDrag(null)}
                      onKeyDown={(e) => projectKey(e, project.id)}
                      onClick={() => onOpenProject(project.id)}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        setMenu({ label: 'Project actions', entries, x: e.clientX, y: e.clientY });
                      }}
                    >
                      <ProjectIcon looks={looksOf(project)} />
                      <span className="thread-title">{project.name}</span>
                      {mark.needs > 0 ? (
                        <span className="needs-count" title={mark.needs === 1 ? '1 thread needs you' : `${mark.needs} threads need you`}>
                          {mark.needs}
                          <span className="unseen"> {mark.needs === 1 ? 'thread needs' : 'threads need'} you</span>
                        </span>
                      ) : mark.working ? (
                        <span className="mark working" role="img" aria-label="working" title="Working" />
                      ) : (
                        mark.unread && (
                          <span className="mark unread" role="img" aria-label="new since you last looked" title="New since you last looked" />
                        )
                      )}
                    </button>
                    <RowMenu owner={project.id} open={menu?.owner === project.id} label="Project actions" entries={() => entries} onMenu={setMenu} />
                  </li>
                );
              })}
            </ul>
          </section>
        )}
        {/* With every thread in a project there is nothing to miss here. */}
        {threads.loaded && !archivedShown && empty && (wanted || threads.byId.size === 0) && <p className="empty">{empty}</p>}
        {groups.map((group) => (
          <section key={group.folder ?? ''} className="group" data-testid="folder-group">
            <h2 title={group.folder ?? undefined}>{folderName(group.folder)}</h2>
            <ul>
              {group.threads.map((thread) => {
                const label = statusLabel(thread.status);
                const shown = openIds.includes(thread.id);
                const classes = ['thread', thread.id === selectedId && 'selected', shown && 'shown'].filter(Boolean);
                if (renaming === thread.id) {
                  return (
                    <li key={thread.id}>
                      <RenameField
                        label="Thread name"
                        name={thread.name ?? ''}
                        onName={(name) => run(call('thread/name/set', { threadId: thread.id, name }))}
                        onDone={() => setRenaming(null)}
                      />
                    </li>
                  );
                }
                return (
                  <li key={thread.id} className="thread-row">
                    <button
                      className={classes.join(' ')}
                      aria-current={thread.id === selectedId ? 'true' : undefined}
                      draggable
                      onDragStart={(e) => {
                        e.dataTransfer.setData('application/x-koda-thread', thread.id);
                        e.dataTransfer.effectAllowed = 'copy';
                      }}
                      // Option-click opens it beside the open one, as in Claude Code.
                      onClick={(e) => onOpen(thread.id, e.altKey)}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        setMenu({ label: 'Thread actions', entries: entriesFor(thread), x: e.clientX, y: e.clientY });
                      }}
                    >
                      <span className="thread-title">{title(thread)}</span>
                      {scheduled.has(thread.id) && (
                        <span className="has-schedule" role="img" aria-label="has a schedule" title="A scheduled job comes back to it">
                          <ClockIcon size={14} />
                        </span>
                      )}
                      {label === 'working' && (
                        <span className="mark working" role="img" aria-label="working" title="Working" />
                      )}
                      {label !== 'working' && label !== 'needs you' && unread.has(thread.id) && (
                        <span className="mark unread" role="img" aria-label="new since you last looked" title="New since you last looked" />
                      )}
                      {label === 'needs you' && <span className="badge needs-you">needs you</span>}
                    </button>
                    <RowMenu owner={thread.id} open={menu?.owner === thread.id} label="Thread actions" entries={() => entriesFor(thread)} onMenu={setMenu} />
                  </li>
                );
              })}
            </ul>
          </section>
        ))}
        {threads.nextCursor && !wanted && (
          <button className="more" onClick={onMore}>
            Show more
          </button>
        )}
        {ran.length > 0 && jobs && (
          <section className="group" data-testid="scheduled-runs">
            <h2>Scheduled runs</h2>
            <ul>
              {ran.map((job) => (
                <li key={job.id} className="thread-row">
                  <button className="thread" onClick={() => openJob(job.id)}>
                    <span className="thread-title">{job.name}</span>
                    <JobMark job={job} state={jobs} />
                  </button>
                </li>
              ))}
            </ul>
          </section>
        )}
        {!archivedShown && conversations}
      </div>
      {menu && (
        <div ref={menuAt}>
          <MenuList
            entries={menu.entries}
            label={menu.label}
            className="menu"
            style={{ left: menu.x, top: menu.y }}
            close={() => setMenu(null)}
          />
        </div>
      )}
      <div className="sidebar-bottom">
        {connectedTo ? (
          <p className="sidebar-foot" data-testid="connected">
            Connected to Koda {connectedTo}
          </p>
        ) : (
          <span />
        )}
        <button className="icon-button" aria-label="Settings" title="Settings (⌘,)" onClick={onSettings}>
          <GearIcon />
        </button>
      </div>
    </nav>
  );
}
