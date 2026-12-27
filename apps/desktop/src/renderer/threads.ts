// The thread list's state, as pure functions of the server's answers and
// notifications. The server sends every connection the threads others start,
// rename, delete and run (`thread/started`, `thread/name/updated`,
// `thread/deleted`, `thread/archived`, `thread/status/changed`), so the
// list stays current without opening any thread. An archived thread leaves
// the list, as Claude Code's desktop app puts it away; the Archived list is
// asked for on its own (`thread/list` with `archived`).
import type { Thread, ThreadListResponse, ThreadStatus, ThreadSummary } from '../protocol/types.gen';
import type { RpcMessage } from './bridge';
import { textIn } from './comments';

export interface ListedThread {
  id: string;
  name: string | null;
  preview: string;
  cwd: string | null;
  updatedAt: number;
  status: ThreadStatus | null;
  /** The project it is in. */
  projectId: string | null;
  /** The thread in one line: what it asks, does or did. */
  summary: ThreadSummary | null;
}

export interface ThreadsState {
  byId: ReadonlyMap<string, ListedThread>;
  /** The next page's cursor; `null` when there's no more. */
  nextCursor: string | null;
  loaded: boolean;
}

export const EMPTY: ThreadsState = { byId: new Map(), nextCursor: null, loaded: false };

/**
 * Whether the list shows `thread`: as `thread/list` does, the threads a
 * person started (the TUI, an app, or from before sources were recorded),
 * not `koda exec` runs, sub-agents' threads or side conversations.
 */
export function listed(thread: Thread): boolean {
  if (thread.ephemeral || thread.parentThreadId) return false;
  return thread.source == null || thread.source === 'cli' || thread.source === 'appServer' || thread.source === 'unknown';
}

function entry(thread: Thread, before?: ListedThread): ListedThread {
  return {
    id: thread.id,
    name: thread.name ?? before?.name ?? null,
    preview: thread.preview || before?.preview || '',
    cwd: thread.cwd ?? before?.cwd ?? null,
    updatedAt: Math.max(thread.updatedAt, before?.updatedAt ?? 0),
    status: thread.status ?? before?.status ?? null,
    // The server leaves out what there is none of.
    projectId: thread.projectId ?? null,
    summary: thread.summary ?? null,
  };
}

/** Add a page of `thread/list`; `fresh` replaces what was there. */
export function withPage(state: ThreadsState, page: ThreadListResponse, fresh: boolean): ThreadsState {
  const byId = new Map(fresh ? [] : state.byId);
  for (const thread of page.data) {
    if (listed(thread)) byId.set(thread.id, entry(thread, byId.get(thread.id)));
  }
  return { byId, nextCursor: page.nextCursor ?? null, loaded: true };
}

/** With `threads` in the list, however far down it they are: a project's. */
export function withThreads(state: ThreadsState, threads: readonly Thread[]): ThreadsState {
  const byId = new Map(state.byId);
  for (const thread of threads) if (listed(thread)) byId.set(thread.id, entry(thread, byId.get(thread.id)));
  return { ...state, byId };
}

/** Apply the server's notifications about threads; others are ignored. */
export function withMessages(state: ThreadsState, batch: readonly RpcMessage[], now = Date.now() / 1000): ThreadsState {
  let byId: Map<string, ListedThread> | null = null;
  const edit = () => (byId ??= new Map(state.byId));
  for (const message of batch) {
    const params = message.params as Record<string, unknown> | undefined;
    switch (message.method) {
      case 'thread/started': {
        const thread = params?.thread as Thread | undefined;
        if (thread && listed(thread)) edit().set(thread.id, entry(thread, state.byId.get(thread.id)));
        break;
      }
      case 'thread/name/updated': {
        const current = (byId ?? state.byId).get(params?.threadId as string);
        if (current) edit().set(current.id, { ...current, name: params?.threadName as string });
        break;
      }
      case 'thread/project/updated': {
        const current = (byId ?? state.byId).get(params?.threadId as string);
        if (current) edit().set(current.id, { ...current, projectId: (params?.projectId as string | undefined) ?? null });
        break;
      }
      case 'thread/summary/updated': {
        const current = (byId ?? state.byId).get(params?.threadId as string);
        if (current) edit().set(current.id, { ...current, summary: (params?.summary as ThreadSummary | undefined) ?? null });
        break;
      }
      case 'thread/deleted':
      case 'thread/archived':
        if ((byId ?? state.byId).has(params?.threadId as string)) edit().delete(params?.threadId as string);
        break;
      case 'turn/started':
      case 'item/started': {
        // A thread's first prompt is its name in the list until it has one.
        const current = (byId ?? state.byId).get(params?.threadId as string);
        const turn = message.method === 'turn/started' ? params?.turn : { items: [params?.item] };
        const prompt = current && !current.preview ? firstPrompt(turn) : '';
        if (current && prompt) edit().set(current.id, { ...current, preview: prompt });
        break;
      }
      case 'thread/status/changed': {
        const current = (byId ?? state.byId).get(params?.threadId as string);
        // A change of status is activity: it moves the thread up.
        if (current) edit().set(current.id, { ...current, status: params?.status as ThreadStatus, updatedAt: now });
        break;
      }
    }
  }
  return byId ? { ...state, byId } : state;
}

/** With `thread` in the list: one brought back from the archive. */
export function withThread(state: ThreadsState, thread: Thread): ThreadsState {
  if (!listed(thread)) return state;
  const byId = new Map(state.byId);
  byId.set(thread.id, entry(thread, byId.get(thread.id)));
  return { ...state, byId };
}

/** The threads of a `thread/list` page that a list shows, in its order. */
export function listedPage(page: ThreadListResponse): ListedThread[] {
  return page.data.filter(listed).map((thread) => entry(thread));
}

export interface FolderGroup {
  /** The folder; `null` for threads too old to have recorded one. */
  folder: string | null;
  threads: ListedThread[];
}

/** The threads by folder: the most recently active folder first, its newest thread first. */
export function byFolder(state: ThreadsState, only: (thread: ListedThread) => boolean = () => true): FolderGroup[] {
  const groups = new Map<string | null, ListedThread[]>();
  for (const thread of [...state.byId.values()].filter(only)) {
    const list = groups.get(thread.cwd) ?? [];
    list.push(thread);
    groups.set(thread.cwd, list);
  }
  return [...groups.entries()]
    .map(([folder, threads]) => ({ folder, threads: threads.sort((a, b) => b.updatedAt - a.updatedAt) }))
    .sort((a, b) => b.threads[0].updatedAt - a.threads[0].updatedAt);
}

/** What a thread's status means to the user: nothing when it's only stored. */
export function statusLabel(status: ThreadStatus | null): string {
  if (!status || status.type === 'notLoaded') return '';
  if (status.type === 'idle') return 'open';
  return status.activeFlags.length ? 'needs you' : 'working';
}

/** The name a thread goes by: its title, else its first prompt, else that it's new. */
export function title(thread: { name?: string | null; preview?: string }): string {
  return thread.name || thread.preview || 'New thread';
}

/** A folder's last part, for a group's heading. */
export function folderName(folder: string | null): string {
  if (!folder) return 'No folder';
  return folder.split('/').filter(Boolean).pop() ?? folder;
}

/** The text of a turn's first user message, if it has one. */
function firstPrompt(turn: unknown): string {
  const items = (turn as { items?: Array<{ type: string; content?: Array<{ type: string; text?: string }> }> } | undefined)?.items;
  const message = items?.find((item) => item.type === 'userMessage');
  return textIn(message?.content ?? []).trim();
}
