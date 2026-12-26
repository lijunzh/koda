// The thread list, as Claude Code's desktop app has it: New thread and
// Search at the top; every folder's threads, the most recently active
// first; a mark on a thread that is working or waiting for you; and a "…"
// menu on each (also on a right-click) to open it beside another, rename,
// fork, archive or delete it. Option-click opens a thread in split view.
// "Archived" shows the threads put away, to read, unarchive or delete.
// Search narrows the list by title as you type and, under those, lists the
// threads in which the text was said (`search.ts`).
import { useEffect, useRef, useState } from 'react';
import type { Thread } from '../protocol/types.gen';
import { call } from './bridge';
import { onAppAction } from './appActions';
import { ArchiveIcon, ClockIcon, GearIcon, MoreIcon, PlusIcon, SearchIcon } from './Icons';
import { useJobsState, useOpenJob } from './jobs';
import { type Entry, MenuButton, MenuList } from './Menu';
import { answered, asking, emptyLine, failed as searchFailed, type Found, IDLE, marked, SEARCH_DELAY_MS, SEARCH_LIMIT, type SearchState, searchTerm, unshown } from './search';
import { JobMark } from './ScheduledPage';
import { useUnread } from './seen';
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
  onNew(): void;
  onMore(): void;
  onSettings(): void;
  /** The server's version while connected; `null` while reconnecting. */
  connectedTo: string | null;
  /** Hidden with Cmd+B: it keeps its search and scroll for when it's back. */
  hidden: boolean;
}

export function Sidebar({ threads, openIds, selectedId, canSplit, onOpen, onOpenThread, onOpenArchived, onOpenFound, archiveTick, page, onScheduled, onNew, onMore, onSettings, connectedTo, hidden }: Props) {
  const [query, setQuery] = useState<string | null>(null);
  // `/resume` alone opens the search, where any thread can be found.
  useEffect(() => onAppAction((action) => action === 'search' && setQuery('')), []);
  const [renaming, setRenaming] = useState<{ id: string; name: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  // A right-click opens the thread's menu at the pointer.
  const [menu, setMenu] = useState<{ thread: ListedThread; x: number; y: number } | null>(null);
  const menuAt = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    const outside = (e: MouseEvent) => {
      if (!menuAt.current?.contains(e.target as Node)) close();
    };
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && close();
    window.addEventListener('mousedown', outside);
    window.addEventListener('keydown', onKey);
    window.addEventListener('blur', close);
    return () => {
      window.removeEventListener('mousedown', outside);
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('blur', close);
    };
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
  const failed = (e: Error) => setError(e.message);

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
      onPick: () => void call('thread/unarchive', { threadId: thread.id }).catch(failed),
    },
    { type: 'separator' },
    { type: 'item', id: 'delete', label: 'Delete', danger: true, onPick: () => void window.koda.deleteThread(thread.id) },
  ];
  const groups = byFolder(threads)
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
  const entriesFor = (thread: ListedThread): Entry[] => [
    { type: 'item', id: 'open', label: 'Open', onPick: () => onOpen(thread.id, false) },
    {
      type: 'item',
      id: 'split',
      label: 'Open in split view',
      disabled: !canSplit || openIds.includes(thread.id),
      onPick: () => onOpen(thread.id, true),
    },
    { type: 'separator' },
    { type: 'item', id: 'rename', label: 'Rename', onPick: () => setRenaming({ id: thread.id, name: thread.name ?? '' }) },
    {
      type: 'item',
      id: 'fork',
      label: 'Fork',
      onPick: () =>
        void call('thread/fork', { threadId: thread.id }).then(
          (answer) => onOpenThread(answer.thread),
          (e: Error) => setError(e.message),
        ),
    },
    { type: 'separator' },
    {
      type: 'item',
      id: 'archive',
      label: 'Archive',
      // Through the main process: a worktree with changes asks first.
      onPick: () => void window.koda.archiveThread(thread.id).catch(failed),
    },
    { type: 'item', id: 'delete', label: 'Delete', danger: true, onPick: () => void window.koda.deleteThread(thread.id) },
  ];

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
        <button className="side-action" aria-current={page?.startsWith('page:') ? 'page' : undefined} onClick={onScheduled}>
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
        {threads.loaded && !archivedShown && empty && <p className="empty">{empty}</p>}
        {error && <p className="problem empty">{error}</p>}
        {groups.map((group) => (
          <section key={group.folder ?? ''} className="group" data-testid="folder-group">
            <h2 title={group.folder ?? undefined}>{folderName(group.folder)}</h2>
            <ul>
              {group.threads.map((thread) => {
                const label = statusLabel(thread.status);
                const shown = openIds.includes(thread.id);
                const classes = ['thread', thread.id === selectedId && 'selected', shown && 'shown'].filter(Boolean);
                if (renaming?.id === thread.id) {
                  return (
                    <li key={thread.id}>
                      <input
                        className="rename-row"
                        aria-label="Thread name"
                        autoFocus
                        maxLength={100}
                        value={renaming.name}
                        onChange={(e) => setRenaming({ id: thread.id, name: e.target.value })}
                        onBlur={() => setRenaming(null)}
                        onKeyDown={(e) => {
                          if (e.key === 'Escape') setRenaming(null);
                          if (e.key === 'Enter' && renaming.name.trim() && !e.nativeEvent.isComposing) {
                            void call('thread/name/set', { threadId: thread.id, name: renaming.name.trim() }).finally(() =>
                              setRenaming(null),
                            );
                          }
                        }}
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
                        setMenu({ thread, x: e.clientX, y: e.clientY });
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
                    <MenuButton label="Thread actions" entries={entriesFor(thread)} className="row-menu" right>
                      <MoreIcon />
                    </MenuButton>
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
            entries={entriesFor(menu.thread)}
            label="Thread actions"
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
