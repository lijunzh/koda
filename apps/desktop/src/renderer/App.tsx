import { useCallback, useEffect, useRef, useState } from 'react';
import type { Thread, UserInput } from '../protocol/types.gen';
import { onAppAction } from './appActions';
import type { Section } from './Settings';
import { call, type RpcMessage, type ServerStatus } from './bridge';
import { hearForDrafts, type QueueDeps } from './drafts';
import { fileText } from './FilesPane';
import { type Listener, Pane } from './Pane';
import { PoppedPanes } from './PoppedPanes';
import { forThread, type Pending, withRequests, without } from './requests';
import { Logo } from './Logo';
import { Reconnects } from './reconnects';
import { ServerLine, UpdateBanner } from './ServerLine';
import { dismissed, NO_NOTES, type ServerNotes, withServerNotes } from './serverNotes';
import { back, canGoBack, canGoForward, forget, forward, here, type History, START, visit } from './history';
import { NewThread } from './NewThread';
import { JobPage } from './JobPage';
import { OpenJob } from './jobs';
import { ScheduledPage } from './ScheduledPage';
import { onlyNewThreads } from './newThreadText';
import { EMPTY, listedPage, type ThreadsState, title, withMessages, withPage, withThread } from './threads';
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
  firstPrompt?: UserInput[];
  /** An archived thread, shown to read. */
  archived?: boolean;
  /** Where a search result opened it: the conversation shows that item. */
  at?: Place;
  /** The scheduled jobs, or one of them, in place of a thread. */
  page?: Page;
}

/** A page of the app's own in a pane. */
type Page = { kind: 'scheduled' } | { kind: 'job'; id: string };

/** What a pane shows, for Back and Forward: a thread's id, or a page's name. */
const placeOf = (pane: PaneState | undefined): string | null =>
  pane?.page ? (pane.page.kind === 'job' ? `page:job:${pane.page.id}` : 'page:scheduled') : (pane?.id ?? null);

/** The page that a place names, if it isn't a thread. */
function pageOf(place: string): Page | null {
  if (place === 'page:scheduled') return { kind: 'scheduled' };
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
    let queued: RpcMessage[] = [];
    let timer: ReturnType<typeof setTimeout> | null = null;
    const flush = () => {
      timer = null;
      const batch = queued;
      queued = [];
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
      queued.push(...batch);
      timer ??= setTimeout(flush, FLUSH_MS);
    });
    return () => {
      stop();
      if (timer) clearTimeout(timer);
    };
  }, []);

  const connected = status?.state === 'connected';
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
    void call('thread/list', { limit: PAGE, sortKey: 'updated_at' }).then((page) => {
      setThreads((state) => withPage(state, page, true));
      seenStore().hearList(listedPage(page));
    });
  }, [connected]);

  const more = useCallback(() => {
    if (!threads.nextCursor) return;
    void call('thread/list', { limit: PAGE, sortKey: 'updated_at', cursor: threads.nextCursor }).then((page) => {
      setThreads((state) => withPage(state, page, false));
      seenStore().hearList(listedPage(page));
    });
  }, [threads.nextCursor]);

  /** A deleted thread's panes close; the last one is left empty. */
  const closeThread = (id: string) => {
    setHistory((h) => forget(h, id));
    setPanes((all) => {
      const left = all.filter((p) => p.id !== id);
      if (left.length === all.length) return all;
      return left.length ? left : [{ key: nextKey++, id: null }];
    });
    setFocused(0);
  };

  /**
   * Open thread `id`: in the pane that has it already, else in the focused
   * pane, or, `beside`, in a new pane next to it (Claude Code's split view).
   */
  const open = useCallback(
    (
      id: string,
      options: { thread?: Thread; beside?: boolean; pane?: number; firstPrompt?: UserInput[]; archived?: boolean; item?: string | null } = {},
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

  /** Show a page of the app's own in the focused pane, or in `pane`. */
  const openPage = useCallback((page: Page, pane?: number) => {
    const where = pane ?? current.current.focused;
    setPanes((all) => all.map((p, i) => (i === where ? { key: nextKey++, id: null, page } : p)));
    setFocused(where);
  }, []);
  const openJob = useCallback((id: string) => openPage({ kind: 'job', id }), [openPage]);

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
      const page = place && pageOf(place);
      if (page) openPage(page);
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
        onNew={start}
        onMore={more}
        onSettings={() => openSettings()}
        connectedTo={connected ? status.serverVersion : null}
      />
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
              className={panes.length > 1 && i === focused ? 'pane focused' : 'pane'}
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
              ) : (
                <NewThread
                  pane={pane.key}
                  threads={threads}
                  onStarted={(thread, input) => open(thread.id, { pane: i, firstPrompt: input })}
                  onResume={(id, archived) => open(id, { archived, pane: i })}
                  onClose={panes.length > 1 ? () => closePane(i) : undefined}
                />
              )}
            </div>
          ))}
        </div>
      </div>
    </div>
    </OpenJob.Provider>
    </Reconnects.Provider>
  );
}
