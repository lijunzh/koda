import { useCallback, useEffect, useRef, useState } from 'react';
import type { Project, Thread } from '../protocol/types.gen';
import { onAppAction } from './appActions';
import type { Section } from './Settings';
import { call, type RpcMessage, type ServerStatus } from './bridge';
import { editDraft, hearForDrafts, type QueueDeps, queuedId } from './drafts';
import { fileText } from './FilesPane';
import type { Entry } from './Menu';
import { type FirstPrompt, type Listener, Pane } from './Pane';
import { PoppedPanes } from './PoppedPanes';
import { ProjectDialog } from './ProjectDialog';
import { PROJECT_THREADS, ProjectPage, type ProjectTab, removeProject } from './ProjectPage';
import { besidePage, useProjects } from './projects';
import { forThread, type Pending, unasked, withRequests, without, withoutThread } from './requests';
import { Logo } from './Logo';
import { Reconnects } from './reconnects';
import { ServerLine, UpdateBanner } from './ServerLine';
import { dismissed, NO_NOTES, type ServerNotes, withServerNotes } from './serverNotes';
import { back, canGoBack, canGoForward, forget, forward, here, type History, START, visit } from './history';
import { NewThread } from './NewThread';
import { JobPage } from './JobPage';
import { OpenJob, reason } from './jobs';
import { OpenThread } from './ThreadMessage';
import { resume } from './resume';
import { ScheduledPage } from './ScheduledPage';
import { onlyNewThreads } from './newThreadText';
import { EMPTY, listedPage, type ThreadsState, title, withMessages, withPage, withThread, withThreads } from './threads';
import { applyPrefs, loadPrefs, type Prefs, savePrefs } from './prefs';
import { Settings } from './Settings';
import { seenStore, useLooking } from './seen';
import { hearForPanels } from './sidePanels';
import { hearForSideChats, rejoinSideChats } from './sideChat';
import { Sidebar } from './Sidebar';
import { type View, VIEWS } from './transcript';
import { WindowTools } from './WindowTools';

/** The open thread: its id at once, the thread once the server has opened it. */
export interface Selected {
  id: string;
  thread?: Thread;
  error?: string;
}

/** A pane of the window: the thread it shows, if any. */
interface PaneState {
  /** Stays the pane's while it shows other threads. */
  key: number;
  id: string | null;
  /** The thread as the server just made it, for a fork. */
  initial?: Thread;
  /** A new thread's first prompt. */
  firstPrompt?: FirstPrompt;
  /** An archived thread, shown to read. */
  archived?: boolean;
  /** Where a search result opened it: the conversation shows that item. */
  at?: Place;
  /** The scheduled jobs, one of them, or a project, in place of a thread. */
  page?: Page;
  /** The pane with the project's page that opened this one beside it, by its key. */
  from?: number;
}

/** A page of the app's own in a pane. */
type Page = { kind: 'scheduled' } | { kind: 'job'; id: string } | { kind: 'project'; id: string; tab?: ProjectTab };

/** What a pane shows, for Back and Forward: a thread's id, or a page's name. */
const placeOf = (pane: PaneState | undefined): string | null =>
  pane?.page ? namePage(pane.page) : (pane?.id ?? null);

const namePage = (page: Page) => (page.kind === 'scheduled' ? 'page:scheduled' : `page:${page.kind}:${page.id}`);

/** Whether the pane of key `key` shows a project's page still: a thread opened in it keeps its key. */
const showsProject = (panes: readonly PaneState[], key: number) => panes.some((p) => p.key === key && p.page?.kind === 'project');

/** The page that a place names, if it isn't a thread. */
function pageOf(place: string): Page | null {
  if (place === 'page:scheduled') return { kind: 'scheduled' };
  if (place.startsWith('page:project:')) return { kind: 'project', id: place.slice('page:project:'.length) };
  return place.startsWith('page:job:') ? { kind: 'job', id: place.slice('page:job:'.length) } : null;
}

/** An item of a conversation to show; `n` tells one click on a search result from the next. */
export interface Place {
  item: string;
  n: number;
}

const PAGE = 50;
/** Live events are applied at most this often, so a fast stream doesn't redraw for every word. */
const FLUSH_MS = 50;
/** Threads side by side, at most. */
export const MAX_PANES = 4;

let nextKey = 1;
let nextPlace = 1;

/** What a thread's queue needs to go out while the thread is off screen. */
const QUEUE_DEPS: QueueDeps = {
  turns: async (threadId) => (await call('thread/read', { threadId, includeTurns: true })).thread.turns ?? [],
  start: (threadId, input) => call('turn/start', { threadId, input }),
  read: fileText,
};

export function App() {
  const [status, setStatus] = useState<ServerStatus | null>(null);
  // A newer Koda installed since the app started, and the one put off with Later.
  const [update, setUpdate] = useState<string | null>(null);
  // What the server says that belongs to no thread (`serverNotes.ts`).
  const [notes, setNotes] = useState<ServerNotes>(NO_NOTES);
  const [later, setLater] = useState<string | null>(null);
  const [threads, setThreads] = useState<ThreadsState>(EMPTY);
  const [panes, setPanes] = useState<PaneState[]>([{ key: 0, id: null }]);
  const [focused, setFocused] = useState(0);
  const [pending, setPending] = useState<readonly Pending[]>([]);
  const [planShown, setPlanShown] = useState(true);
  const [detailsShown, setDetailsShown] = useState(true);
  const [prefs, setPrefs] = useState<Prefs>(() => loadPrefs(window.localStorage));
  // The view the app opens in is a setting; Ctrl+O changes it for now.
  const [view, setView] = useState<View>(prefs.view);
  // Settings, and the section it opens at (API keys for `/key`, shortcuts for Cmd+/).
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsAt, setSettingsAt] = useState<Section | undefined>(undefined);
  const openSettings = (at?: Section) => {
    setSettingsAt(at);
    setSettingsOpen(true);
  };
  // Where the window has been, for Back and Forward.
  const [history, setHistory] = useState<History>(START);
  // On a Mac the window's own buttons sit in the app's top bar, except in
  // full screen, which has none: the stylesheet leaves them room.
  useEffect(() => {
    const root = document.documentElement;
    root.dataset.platform = window.koda.platform;
    return window.koda.onFullScreen((full) => {
      if (full) root.dataset.fullscreen = '';
      else delete root.dataset.fullscreen;
    });
  }, []);
  // The theme and the width are attributes the stylesheet reads.
  useEffect(() => {
    applyPrefs(document.documentElement, prefs);
    savePrefs(window.localStorage, prefs);
    void window.koda.setAppPrefs({ notifications: prefs.notifications, keepAwake: prefs.keepAwake }).catch(() => {});
  }, [prefs]);
  // `open` runs after awaits (a new thread's dialog): it reads these, not a render's.
  const current = useRef({ panes, focused, history });
  current.current = { panes, focused, history };
  // Whatever the focused pane shows is where the window is: opening a
  // thread, starting one and moving to another pane all count.
  const shown = placeOf(panes[focused]);
  useEffect(() => setHistory((h) => visit(h, shown)), [shown]);
  // The threads this window knows are archived: one opened from the
  // Archived list, or archived while the app ran. Opening one reads it.
  const archivedIds = useRef(new Set<string>());
  // Goes up when the archive changes, for the Archived list to ask again.
  const [archiveTick, setArchiveTick] = useState(0);
  /** The server's events, waiting for the next batch. */
  const queued = useRef<RpcMessage[]>([]);
  // A pane left thread `id`: who answers its requests now isn't told here.
  const left = useCallback((id: string) => {
    queued.current = unasked(queued.current, id);
    setPending((state) => withoutThread(state, id));
  }, []);
  const listeners = useRef(new Set<Listener>());
  const subscribe = useCallback((listener: Listener) => {
    listeners.current.add(listener);
    return () => void listeners.current.delete(listener);
  }, []);

  // Ctrl+O cycles Normal, Thinking and Verbose, as in Claude Code's desktop app.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey && !e.metaKey && !e.altKey && e.key.toLowerCase() === 'o') {
        e.preventDefault();
        setView((v) => VIEWS[(VIEWS.indexOf(v) + 1) % VIEWS.length]);
      }
      // Ctrl+T hides or shows the plan, as in Claude Code.
      if (e.ctrlKey && !e.metaKey && !e.altKey && e.key.toLowerCase() === 't') {
        e.preventDefault();
        setPlanShown((shown) => !shown);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  useEffect(() => {
    const stop = window.koda.onStatus(setStatus);
    void window.koda.status().then(setStatus);
    return stop;
  }, []);

  // What the server said before this window listened, such as the config
  // warnings it sends as the app connects.
  useEffect(() => {
    void window.koda.serverNotes().then((said) => setNotes((state) => withServerNotes(state, said)));
  }, []);

  useEffect(() => {
    const stop = window.koda.onUpdate(setUpdate);
    void window.koda.update().then((version) => version && setUpdate(version));
    return stop;
  }, []);

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | null = null;
    const flush = () => {
      timer = null;
      const batch = queued.current;
      queued.current = [];
      setThreads((state) => withMessages(state, batch));
      setPending((state) => withRequests(state, batch));
      setNotes((state) => withServerNotes(state, batch));
      for (const listener of listeners.current) listener(batch);
      // Threads' prompt boxes, kept while they're off screen (`drafts.ts`).
      hearForDrafts(batch, QUEUE_DEPS);
      // And their side panels, with their shells and pages (`sidePanels.ts`),
      // and their side chats (`sideChat.ts`).
      hearForPanels(batch);
      hearForSideChats(batch);
      // What finished while nobody looked (`seen.ts`).
      seenStore().hear(batch);
      for (const message of batch) {
        const params = message.params as { threadId?: string } | undefined;
        if (!params?.threadId) continue;
        const id = params.threadId;
        if (message.method === 'thread/deleted') {
          archivedIds.current.delete(id);
          closeThread(id);
          setArchiveTick((n) => n + 1);
        }
        // An archived thread is closed on the server: its pane goes, as
        // Claude Code's desktop app puts the thread away.
        if (message.method === 'thread/archived') {
          archivedIds.current.add(id);
          closeThread(id);
          setArchiveTick((n) => n + 1);
        }
        // Brought back: it is listed again, and a pane reading it opens it.
        if (message.method === 'thread/unarchived') {
          archivedIds.current.delete(id);
          setArchiveTick((n) => n + 1);
          setPanes((all) => all.map((p) => (p.id === id && p.archived ? { key: nextKey++, id } : p)));
          void call('thread/read', { threadId: id }).then(
            (answer) => setThreads((state) => withThread(state, answer.thread)),
            () => {},
          );
        }
      }
    };
    const stop = window.koda.onMessages((batch) => {
      queued.current.push(...batch);
      timer ??= setTimeout(flush, FLUSH_MS);
    });
    return () => {
      stop();
      if (timer) clearTimeout(timer);
    };
  }, []);

  const connected = status?.state === 'connected';
  const [makingProject, setMakingProject] = useState(false);
  // Each time the connection comes back after it was lost, everything tied to
  // the old one is made again ([`Reconnects`]).
  const [reconnects, setReconnects] = useState(0);
  // Side chats are kept whether or not their thread is shown: each joins its fork again.
  useEffect(() => {
    if (reconnects > 0) rejoinSideChats();
  }, [reconnects]);
  const everConnected = useRef(false);
  // The list, afresh each time the app (re)connects; requests from before are
  // gone with the connection, and each open pane joins its thread again,
  // which has the server send the ones still waiting.
  useEffect(() => {
    if (!connected) return;
    if (everConnected.current) setReconnects((n) => n + 1);
    everConnected.current = true;
    setPending([]);
    // Those in no project; the projects' are asked for below. With the latest
    // of all, whose folder New thread offers.
    const latest = call('thread/list', { limit: 1, sortKey: 'updated_at' }).then((page) => page.data, () => []);
    void call('thread/list', { projectId: null, limit: PAGE, sortKey: 'updated_at' }).then(async (page) => {
      const first = await latest;
      setThreads((state) => withThreads(withPage(state, page, true), first));
      seenStore().hearList(listedPage(page));
      setListed((n) => n + 1);
    });
  }, [connected]);
  // How many times the list was asked for afresh, which drops what was added to it.
  const [listed, setListed] = useState(0);
  const { projects, move: moveProject } = useProjects(connected, reconnects);
  const addThreads = useCallback((more: Thread[]) => {
    setThreads((state) => withThreads(state, more));
    seenStore().hearList(listedPage({ data: more }));
  }, []);
  // Each project's threads, which its row in the sidebar tells of, however far
  // down the list they are.
  const projectIds = projects?.map((p) => p.id).sort().join(' ') ?? '';
  useEffect(() => {
    if (!listed || !projectIds) return;
    for (const projectId of projectIds.split(' ')) {
      call('thread/list', { projectId, limit: PROJECT_THREADS, sortKey: 'updated_at' }).then((page) => addThreads(page.data), () => {});
    }
  }, [listed, projectIds, addThreads]);
  // A project that was removed takes its page with it, from Back and Forward too.
  useEffect(() => {
    if (!projects) return;
    const gone = (page: Page | null | undefined) => page?.kind === 'project' && !projects.some((p) => p.id === page.id);
    setHistory((h) => h.places.filter((place) => place && gone(pageOf(place))).reduce((left, place) => forget(left, place!), h));
    setPanes((all) => (all.some((p) => gone(p.page)) ? all.map((p) => (gone(p.page) ? { key: nextKey++, id: null } : p)) : all));
  }, [projects]);

  const more = useCallback(() => {
    if (!threads.nextCursor) return;
    void call('thread/list', { projectId: null, limit: PAGE, sortKey: 'updated_at', cursor: threads.nextCursor }).then((page) => {
      setThreads((state) => withPage(state, page, false));
      seenStore().hearList(listedPage(page));
    });
  }, [threads.nextCursor]);

  /** A deleted thread's panes close; the last one is left empty. */
  const closeThread = (id: string) => {
    setHistory((h) => forget(h, id));
    // Every client is told of each thread that goes, shown here or not: the focus
    // stays on its pane, or goes to the one before if that pane went, as with ✕.
    const without = (all: PaneState[]) => {
      const left = all.filter((p) => p.id !== id);
      return left.length === all.length ? all : left.length ? left : [empty];
    };
    const empty: PaneState = { key: nextKey++, id: null };
    setPanes(without);
    const { panes, focused } = current.current;
    const at = panes.findIndex((p) => p.id === id);
    if (at < 0) return;
    const next = Math.max(0, focused >= at ? focused - 1 : focused);
    // Another may go before the window is drawn again.
    current.current = { ...current.current, panes: without(panes), focused: next };
    setFocused(next);
  };

  /**
   * Open thread `id`: in the pane that has it already, else in the focused
   * pane, or, `beside`, in a new pane next to it (Claude Code's split view).
   */
  const open = useCallback(
    (
      id: string,
      options: { thread?: Thread; beside?: boolean; pane?: number; firstPrompt?: FirstPrompt; archived?: boolean; item?: string | null } = {},
    ) => {
      const { panes, focused } = current.current;
      const place = options.item ? { item: options.item, n: nextPlace++ } : undefined;
      const at = panes.findIndex((p) => p.id === id);
      if (at >= 0) {
        // Open already: a search result still shows where it matched.
        if (place) setPanes(panes.map((p, i) => (i === at ? { ...p, at: place } : p)));
        setFocused(at);
        return;
      }
      if (options.archived) archivedIds.current.add(id);
      const next: PaneState = {
        key: nextKey++,
        id,
        initial: options.thread,
        firstPrompt: options.firstPrompt,
        archived: archivedIds.current.has(id),
        at: place,
      };
      if (options.beside && panes.length < MAX_PANES) {
        const where = (options.pane ?? focused) + 1;
        setPanes([...panes.slice(0, where), next, ...panes.slice(where)]);
        setFocused(where);
        return;
      }
      const where = Math.min(options.pane ?? focused, panes.length - 1);
      setPanes(panes.map((p, i) => (i === where ? { ...next, key: p.key } : p)));
      setFocused(where);
    },
    [],
  );

  /** Show a page of the app's own in the focused pane, or in `pane`; a project's, where it is shown already. */
  const openPage = useCallback((page: Page, pane?: number) => {
    const at = current.current.panes.findIndex((p) => p.page?.kind === 'project' && namePage(p.page) === namePage(page));
    if (at >= 0) return setFocused(at);
    const where = pane ?? current.current.focused;
    setPanes((all) => all.map((p, i) => (i === where ? { key: nextKey++, id: null, page } : p)));
    setFocused(where);
  }, []);
  const openJob = useCallback((id: string) => openPage({ kind: 'job', id }), [openPage]);

  /** Open a thread from the project's page in the pane of key `page` (`besidePage`); with that page gone, the user went elsewhere and it stays in the list. */
  const openFromProject = (page: number, id: string, options: { thread?: Thread; archived?: boolean } = {}) => {
    const { panes } = current.current;
    if (panes.some((p) => p.id === id)) return open(id, options);
    const where = showsProject(panes, page) && besidePage(panes, page, MAX_PANES);
    if (!where) return;
    open(id, { ...options, ...where });
    setPanes((all) => all.map((p) => (p.id === id ? { ...p, from: page } : p)));
  };

  /**
   * A thread that started from the project's page in the pane of key `page`: send `firstPrompt`, and open it.
   * It goes to work whether or not its pane stays; with the page gone, it gets none.
   */
  const startedInProject = (page: number, thread: Thread, { input, held }: FirstPrompt) => {
    call('turn/start', { threadId: thread.id, input }).catch((e: unknown) =>
      // Kept with why, as a queued one that fails off screen is.
      editDraft(thread.id, (draft) => ({ ...draft, queued: [{ ...held, id: queuedId(), input }, ...draft.queued], error: reason(e) })),
    );
    openFromProject(page, thread.id);
  };

  /** What a project's menu offers; `rename` changes its name where the menu is, and `failed` says why it couldn't be removed. */
  const projectEntries = (project: Project, rename: () => void, failed: (e: unknown) => void): Entry[] => [
    { type: 'item', id: 'new', label: 'New thread', onPick: () => showProject(project.id, 'threads', true) },
    { type: 'separator' },
    { type: 'item', id: 'rename', label: 'Rename', onPick: rename },
    { type: 'item', id: 'settings', label: 'Settings', onPick: () => showProject(project.id, 'settings') },
    { type: 'separator' },
    { type: 'item', id: 'delete', label: 'Delete…', danger: true, onPick: () => void removeProject(project.id).catch(failed) },
  ];
  // The project whose menu's "New thread" wants the cursor in its box; `n` tells one click from the next.
  const [prompting, setPrompting] = useState<{ id: string; n: number } | null>(null);
  const setTab = (id: string, tab: ProjectTab) =>
    setPanes((all) => all.map((p) => (p.page?.kind === 'project' && p.page.id === id ? { ...p, page: { ...p.page, tab } } : p)));
  /** Show project `id`'s page at `tab`, with the cursor in its box if `prompt`. */
  const showProject = (id: string, tab: ProjectTab, prompt = false) => {
    setPrompting(prompt ? { id, n: nextPlace++ } : null);
    const { panes } = current.current;
    // In place of another project's, whose threads beside it go with it.
    const other = panes.find((p) => p.page?.kind === 'project');
    if (other && (other.page as { id: string }).id !== id) {
      const left = panes.filter((p) => p.from !== other.key);
      setPanes(left.map((p) => (p === other ? { key: nextKey++, id: null, page: { kind: 'project', id, tab } } : p)));
      setFocused(left.indexOf(other));
      return;
    }
    openPage({ kind: 'project', id, tab });
    setTab(id, tab);
  };

  const closePane = (index: number) => {
    setPanes((all) => all.filter((_, i) => i !== index));
    setFocused((f) => Math.max(0, f >= index ? f - 1 : f));
  };

  // "New thread" turns the focused pane into a new one: nothing starts
  // until its first prompt.
  const start = useCallback(() => {
    const { focused } = current.current;
    setPanes((all) => all.map((p, i) => (i === focused ? { key: nextKey++, id: null } : p)));
  }, []);

  /** Back or Forward: to the thread shown before or after, in its pane if it has one still. */
  const travel = useCallback(
    (step: (history: History) => History) => {
      const next = step(current.current.history);
      if (next === current.current.history) return;
      setHistory(next);
      const place = here(next);
      const page = place ? pageOf(place) : null;
      // One on screen stays as it is.
      const shown = current.current.panes.some((p) => p.page && namePage(p.page) === place);
      if (page?.kind === 'project' && !shown) showProject(page.id, 'threads');
      else if (page) openPage(page);
      else if (place) open(place);
      else start();
    },
    [open, openPage, start],
  );
  const toggleSidebar = useCallback(() => setPrefs((p) => ({ ...p, sidebar: !p.sidebar })), []);

  // `/new` and `/key` in a prompt box, as Cmd+N and Cmd+, below.
  // What is on screen is seen; the rest gets a dot as it finishes (`seen.ts`).
  useLooking();
  useEffect(() => seenStore().setViewing(panes.flatMap((p) => (p.id ? [p.id] : []))), [panes]);
  // Notifications, as Claude Code's: about a listed thread not on screen;
  // a click opens it.
  useEffect(() => {
    const listed = [...threads.byId.values()].map((s) => ({ id: s.id, title: title(s), active: s.status?.type === 'active' }));
    const viewing = panes.flatMap((p) => (p.id ? [p.id] : []));
    void window.koda.setAttention({ threads: listed, viewing }).catch(() => {});
  }, [threads, panes]);
  useEffect(() => onlyNewThreads(panes.flatMap((p) => (p.id ? [] : [p.key]))), [panes]);
  useEffect(() => window.koda.onOpenThread((id) => open(id)), [open]);
  // From a message between threads: the other one may be archived since.
  const openThread = useCallback((id: string) => resume(id, (id, archived) => open(id, { archived })), [open]);
  useEffect(() => window.koda.onOpenJob(openJob), [openJob]);
  // `search` is the sidebar's (`/resume` alone).
  useEffect(
    () =>
      onAppAction((action) => {
        if (action === 'search') return;
        if (action === 'new') start();
        else if (action === 'scheduled') openPage({ kind: 'scheduled' });
        else openSettings(action === 'keys' ? 'keys' : undefined);
      }),
    [openPage, start],
  );

  // Cmd+N starts a thread and Cmd+Ctrl+W takes the focused one out of
  // split view, as in Claude Code's desktop app; so do Cmd+B for the
  // sidebar and Cmd+[ and Cmd+] for Back and Forward.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey && !e.shiftKey && !e.altKey && !e.ctrlKey && e.key.toLowerCase() === 'n') {
        e.preventDefault();
        start();
      }
      // Cmd+, opens Settings, as everywhere on a Mac.
      if (e.metaKey && !e.shiftKey && !e.altKey && !e.ctrlKey && e.key === ',') {
        e.preventDefault();
        openSettings();
      }
      // Cmd+/ shows the keyboard shortcuts, as in Claude Code's desktop app.
      if (e.metaKey && !e.shiftKey && !e.altKey && !e.ctrlKey && e.key === '/') {
        e.preventDefault();
        openSettings('shortcuts');
      }
      if (e.metaKey && !e.shiftKey && !e.altKey && !e.ctrlKey) {
        const act = e.key.toLowerCase() === 'b' ? toggleSidebar : e.key === '[' ? () => travel(back) : e.key === ']' ? () => travel(forward) : null;
        if (act) {
          e.preventDefault();
          act();
        }
      }
      if (e.metaKey && e.ctrlKey && !e.shiftKey && !e.altKey && e.key.toLowerCase() === 'w') {
        const { panes, focused } = current.current;
        if (panes.length > 1) {
          e.preventDefault();
          setPanes((all) => all.filter((_, i) => i !== focused));
          setFocused((f) => Math.max(0, f - 1));
        }
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [start, travel, toggleSidebar]);

  const answer = async (id: number | string, result: unknown) => {
    await window.koda.respond(id, result);
    setPending((state) => without(state, id));
  };

  // Once there's a list, it stays while the app gets back to the server.
  const reconnecting = status?.state === 'reconnecting' && threads.loaded;
  if (!connected && !reconnecting) {
    return (
      <main className="status">
        <div className="window-band" />
        <Logo size={56} />
        <h1>Koda</h1>
        <ServerLine status={status} />
        <PoppedPanes />
      </main>
    );
  }
  const openIds = panes.flatMap((p) => (p.id ? [p.id] : []));
  return (
    <Reconnects.Provider value={reconnects}>
    <OpenJob.Provider value={openJob}>
    <OpenThread.Provider value={openThread}>
    <div className={prefs.sidebar ? 'layout' : 'layout no-sidebar'}>
      <div className="window-band" />
      {/* Popped-out panes kept open whichever thread is shown (`PoppedPanes.tsx`). */}
      <PoppedPanes />
      <WindowTools
        sidebarShown={prefs.sidebar}
        onSidebar={toggleSidebar}
        canGoBack={canGoBack(history)}
        canGoForward={canGoForward(history)}
        onBack={() => travel(back)}
        onForward={() => travel(forward)}
      />
      <Sidebar
        hidden={!prefs.sidebar}
        threads={threads}
        openIds={openIds}
        selectedId={panes[focused]?.id ?? null}
        canSplit={panes.length < MAX_PANES}
        onOpen={(id, beside) => open(id, { beside })}
        onOpenThread={(thread) => open(thread.id, { thread })}
        onOpenArchived={(id) => open(id, { archived: true })}
        onOpenFound={({ thread, itemId }, how) => {
          // One further down than the list has loaded joins it, as the open thread it now is.
          if (!how.archived) setThreads((state) => (state.byId.has(thread.id) ? state : withThread(state, thread)));
          open(thread.id, { beside: how.beside, archived: how.archived, item: itemId });
        }}
        archiveTick={archiveTick}
        page={placeOf(panes[focused])}
        onScheduled={() => openPage({ kind: 'scheduled' })}
        projects={projects}
        onOpenProject={(id) => showProject(id, 'threads')}
        onNewProject={() => setMakingProject(true)}
        projectEntries={projectEntries}
        onMoveProject={moveProject}
        onNew={start}
        onMore={more}
        onSettings={() => openSettings()}
        connectedTo={connected ? status.serverVersion : null}
      />
      {makingProject && (
        <ProjectDialog threads={threads} onClose={() => setMakingProject(false)} onSaved={(project) => showProject(project.id, 'threads')} />
      )}
      {settingsOpen && (
        <Settings
          prefs={prefs}
          onPrefs={(next) => {
            // A new default view shows at once.
            if (next.view !== prefs.view) setView(next.view);
            setPrefs(next);
          }}
          appVersion={status?.state === 'connected' ? status.appVersion : null}
          version={connected ? status.serverVersion : null}
          onClose={() => setSettingsOpen(false)}
          initialSection={settingsAt}
        />
      )}
      <div className="main-column">
        {reconnecting && <ServerLine status={status} />}
        {connected && update && update !== later && (
          <UpdateBanner version={update} appVersion={status.appVersion} onLater={() => setLater(update)} />
        )}
        {notes.shown.map((note) => (
          <div key={note.text} className={`banner server-note ${note.tone}`} data-testid="server-note">
            <p>
              {note.text}
              {note.details && <span className="detail">{note.details}</span>}
            </p>
            <div className="actions">
              <button onClick={() => setNotes((state) => dismissed(state, note.text))}>Dismiss</button>
            </div>
          </div>
        ))}
        <div
          className="panes"
          // A thread dragged from the list opens beside the pane it's dropped on.
          onDragOver={(e) => {
            if (e.dataTransfer.types.includes('application/x-koda-thread')) e.preventDefault();
          }}
          onDrop={(e) => {
            const id = e.dataTransfer.getData('application/x-koda-thread');
            const pane = Number((e.target as HTMLElement).closest('[data-pane]')?.getAttribute('data-pane') ?? focused);
            if (id) open(id, { beside: true, pane });
          }}
        >
          {panes.map((pane, i) => (
            <div
              key={pane.key}
              data-pane={i}
              data-testid="pane"
              // A card's Esc answers keys pressed in its own pane only.
              data-request-scope
              className={['pane', panes.length > 1 && i === focused && 'focused', panes.length > 1 && pane.page?.kind === 'project' && 'beside'].filter(Boolean).join(' ')}
              onMouseDownCapture={() => setFocused(i)}
              onFocusCapture={() => setFocused(i)}
            >
              {pane.id ? (
                <Pane
                  key={pane.id}
                  id={pane.id}
                  initial={pane.initial}
                  firstPrompt={pane.firstPrompt}
                  archived={pane.archived}
                  at={pane.at}
                  subscribe={subscribe}
                  listed={threads.byId.get(pane.id)}
                  requests={forThread([...pending], pane.id)}
                  pending={pending}
                  onLeft={left}
                  onAnswer={answer}
                  view={view}
                  onView={setView}
                  planShown={planShown}
                  detailsShown={detailsShown}
                  onDetails={setDetailsShown}
                  onOpen={(thread) => open(thread.id, { thread, pane: i })}
                  onResume={(id, archived) => open(id, { archived, pane: i })}
                  onClose={panes.length > 1 ? () => closePane(i) : undefined}
                />
              ) : pane.page?.kind === 'scheduled' ? (
                <ScheduledPage
                  threads={threads}
                  onOpenJob={(id) => openPage({ kind: 'job', id }, i)}
                  onClose={panes.length > 1 ? () => closePane(i) : undefined}
                />
              ) : pane.page?.kind === 'job' ? (
                <JobPage
                  key={pane.page.id}
                  id={pane.page.id}
                  threads={threads}
                  onList={() => openPage({ kind: 'scheduled' }, i)}
                  onOpenThread={(id) => open(id, { pane: i })}
                  onClose={panes.length > 1 ? () => closePane(i) : undefined}
                />
              ) : pane.page?.kind === 'project' ? (
                projects?.some((p) => p.id === (pane.page as { id: string }).id) && (
                  <ProjectPage
                    key={pane.page.id}
                    project={projects.find((p) => p.id === (pane.page as { id: string }).id)!}
                    tab={pane.page.tab ?? 'threads'}
                    onTab={(tab) => setTab((pane.page as { id: string }).id, tab)}
                    entries={projectEntries}
                    threads={threads}
                    menu={{
                      projects,
                      canSplit: (thread) => panes.length < MAX_PANES && !openIds.includes(thread.id),
                      onOpen: (id, beside) => (beside && panes.length < MAX_PANES ? open(id, { beside, pane: i }) : openFromProject(pane.key, id)),
                      onOpenThread: (thread) => openFromProject(pane.key, thread.id, { thread }),
                    }}
                    openIds={openIds}
                    archiveTick={archiveTick}
                    pane={pane.key}
                    fresh={listed}
                    onOpen={(id, archived) => openFromProject(pane.key, id, { archived })}
                    onStarted={(thread, firstPrompt) => startedInProject(pane.key, thread, firstPrompt)}
                    promptAt={prompting?.id === pane.page.id ? prompting.n : 0}
                    onThreads={addThreads}
                    onClose={panes.length > 1 ? () => closePane(i) : undefined}
                  />
                )
              ) : (
                <NewThread
                  pane={pane.key}
                  threads={threads}
                  onStarted={(thread, firstPrompt) => open(thread.id, { pane: i, firstPrompt })}
                  onResume={(id, archived) => open(id, { archived, pane: i })}
                  onClose={panes.length > 1 ? () => closePane(i) : undefined}
                />
              )}
            </div>
          ))}
        </div>
      </div>
    </div>
    </OpenThread.Provider>
    </OpenJob.Provider>
    </Reconnects.Provider>
  );
}
