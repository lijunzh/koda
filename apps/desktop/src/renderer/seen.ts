// What the user has seen of each thread, for the dot on a thread in the
// list and the "New" line in its conversation, as Claude Code's desktop app
// marks what came since the last visit (and Codex its unread threads).
//
// A thread is being looked at while a pane shows it and the window has the
// keyboard. One that finishes a turn otherwise gets the dot, until it is
// looked at. What was last seen is kept in the page's storage, so it holds
// over a restart: a thread that was written since it was last seen gets its
// dot as the list loads. A thread never opened here has none, since nobody
// left it: it may have been read in the terminal.
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import type { JobRunUpdatedNotification } from '../protocol/types.gen';
import type { RpcMessage } from './bridge';
import type { ListedThread } from './threads';
import { type TurnView, turnRows, type View } from './transcript';

interface Seen {
  /** The last item of the conversation then; null while it had none. */
  item: string | null;
  /** When, in Unix seconds. */
  at: number;
}

const KEY = 'koda.seen';
/** Threads remembered: the most recently seen. */
const MAX_KEPT = 300;
/** The server's times are whole seconds, and a reply is written a moment after it shows. */
const SLACK_SECS = 2;

const seconds = () => Date.now() / 1000;

/** The store, apart from the page's own, so that tests can make one. */
export class SeenStore {
  private readonly seen: Map<string, Seen>;
  private viewing: ReadonlySet<string> = new Set();
  private looking = true;
  private readonly active = new Set<string>();
  private unread: ReadonlySet<string> = new Set();
  /**
   * The scheduled runs going on in threads that had nothing new when they
   * began, with their thread, and whether a turn ended there since.
   */
  private readonly quiet = new Map<string, { thread: string; ended: boolean }>();
  /** The scheduled runs going on that were heard of. */
  private readonly known = new Set<string>();
  private readonly watchers = new Set<() => void>();

  constructor(
    private readonly storage: Pick<Storage, 'getItem' | 'setItem'>,
    private readonly now: () => number = seconds,
  ) {
    let kept: unknown = null;
    try {
      kept = JSON.parse(storage.getItem(KEY) ?? 'null');
    } catch {
      // Unreadable: as if nothing had been seen.
    }
    const entries = Object.entries((kept ?? {}) as Record<string, Partial<Seen> | null>);
    this.seen = new Map(
      entries.flatMap(([id, s]) =>
        typeof s?.at === 'number' ? [[id, { item: typeof s.item === 'string' ? s.item : null, at: s.at }] as const] : [],
      ),
    );
  }

  watch = (watcher: () => void) => {
    this.watchers.add(watcher);
    return () => void this.watchers.delete(watcher);
  };

  /** The threads with something new: the same set until it changes. */
  unreadNow = (): ReadonlySet<string> => this.unread;

  /** The last item seen of thread `id`. */
  itemOf(id: string): string | null {
    return this.seen.get(id)?.item ?? null;
  }

  /** When thread `id` was last seen, in Unix seconds: now, for one being looked at; 0, never. */
  seenAt(id: string): number {
    return this.isSeen(id) ? this.now() : (this.seen.get(id)?.at ?? 0);
  }

  /** The conversation of `id` was seen up to `item`. */
  sawItem(id: string, item: string | null) {
    this.saw([id], item);
  }

  /** The threads on screen now: those that left it were seen until now. */
  setViewing(ids: readonly string[]) {
    const next = new Set(ids);
    if (this.looking) this.saw([...this.viewing, ...next]);
    this.viewing = next;
  }

  /** The window got or lost the keyboard, or is closing. */
  setLooking(looking: boolean) {
    if (this.looking || looking) this.saw([...this.viewing]);
    this.looking = looking;
  }

  /** A page of the thread list came. */
  hearList(threads: Iterable<ListedThread>) {
    const fresh: string[] = [];
    for (const thread of threads) {
      if (thread.status?.type === 'active') {
        this.active.add(thread.id);
        continue;
      }
      this.active.delete(thread.id);
      const seen = this.seen.get(thread.id);
      if (seen && thread.updatedAt > seen.at + SLACK_SECS && !this.isSeen(thread.id)) fresh.push(thread.id);
    }
    this.setUnread(new Set([...this.unread, ...fresh]));
  }

  hear(batch: readonly RpcMessage[]) {
    const unread = new Set(this.unread);
    for (const message of batch) {
      if (message.method === 'job/run/updated') {
        this.hearRun(message.params as JobRunUpdatedNotification, unread);
        continue;
      }
      const params = message.params as { threadId?: string; status?: { type?: string } } | undefined;
      const id = params?.threadId;
      if (!id) continue;
      if (message.method === 'thread/deleted' || message.method === 'thread/archived') {
        unread.delete(id);
        this.active.delete(id);
        if (this.seen.delete(id)) this.save();
      }
      if (message.method !== 'thread/status/changed') continue;
      const runs = [...this.quiet].filter(([, run]) => run.thread === id);
      if (params.status?.type === 'active') {
        this.active.add(id);
        // Another turn may be the user's own, and its answer is news.
        for (const [run, { ended }] of runs) if (ended) this.quiet.delete(run);
      } else if (this.active.delete(id)) {
        for (const [, run] of runs) run.ended = true;
        if (this.isSeen(id)) this.saw([id]);
        else unread.add(id);
      }
    }
    this.setUnread(unread);
  }

  /** A run that found nothing leaves the thread it came back to as it was. */
  private hearRun({ run }: JobRunUpdatedNotification, unread: Set<string>) {
    if (!run.threadId) return;
    if (run.endedAt == null) {
      if (this.known.has(run.id)) return;
      this.known.add(run.id);
      if (!unread.has(run.threadId)) this.quiet.set(run.id, { thread: run.threadId, ended: false });
      return;
    }
    this.known.delete(run.id);
    if (!this.quiet.delete(run.id) || !run.quiet) return;
    unread.delete(run.threadId);
    // For the next list, whose times would tell of the run.
    const seen = this.seen.get(run.threadId);
    if (seen) this.seen.set(run.threadId, { ...seen, at: this.now() });
    this.save();
  }

  /** Whether the window has the keyboard. */
  isLooking(): boolean {
    return this.looking;
  }

  private isSeen(id: string) {
    return this.looking && this.viewing.has(id);
  }

  private saw(ids: readonly string[], item?: string | null) {
    if (!ids.length) return;
    for (const id of ids) {
      const before = this.seen.get(id);
      // Again at the end: the ones dropped are the longest unseen.
      this.seen.delete(id);
      this.seen.set(id, { item: item === undefined ? (before?.item ?? null) : item, at: this.now() });
    }
    for (const id of this.seen.keys()) {
      if (this.seen.size <= MAX_KEPT) break;
      this.seen.delete(id);
    }
    this.save();
    const unread = new Set(this.unread);
    for (const id of ids) unread.delete(id);
    this.setUnread(unread);
  }

  private save() {
    try {
      this.storage.setItem(KEY, JSON.stringify(Object.fromEntries(this.seen)));
    } catch {
      // Storage is full or unavailable: it holds until the app closes.
    }
  }

  private setUnread(next: ReadonlySet<string>) {
    if (next.size === this.unread.size && [...next].every((id) => this.unread.has(id))) return;
    this.unread = next;
    for (const watcher of this.watchers) watcher();
  }
}

let store: SeenStore | null = null;
/** The page's store. */
export const seenStore = () => (store ??= new SeenStore(window.localStorage));

/** The threads that show the dot. */
export function useUnread(): ReadonlySet<string> {
  return useSyncExternalStore(seenStore().watch, seenStore().unreadNow);
}

/** Follow the window: what is on screen while another app has the keyboard isn't seen. */
export function useLooking() {
  useEffect(() => {
    const looks = () => seenStore().setLooking(true);
    const leaves = () => seenStore().setLooking(false);
    window.addEventListener('focus', looks);
    window.addEventListener('blur', leaves);
    window.addEventListener('pagehide', leaves);
    return () => {
      window.removeEventListener('focus', looks);
      window.removeEventListener('blur', leaves);
      window.removeEventListener('pagehide', leaves);
    };
  }, []);
}

const itemsOf = (turns: readonly TurnView[]) => turns.flatMap((turn) => turn.items);

/** The last item there was to see; a reply still being written isn't seen yet. */
export function lastSeen(turns: readonly TurnView[]): string | null {
  const written = turns.flatMap((turn) =>
    turn.items.filter((item) => item.type !== 'agentMessage' || item.completedAtMs || turn.status !== 'inProgress'),
  );
  return written.at(-1)?.id ?? null;
}

/** Whether a reply came after item `seen`. */
export function repliedSince(turns: readonly TurnView[], seen: string): boolean {
  const items = itemsOf(turns);
  const at = items.findIndex((item) => item.id === seen);
  return at >= 0 && items.slice(at + 1).some((item) => item.type === 'agentMessage' && item.text.trim() !== '');
}

/**
 * The row the "New" line goes above: the first whose every item came after
 * `seen`, but not a prompt, which the user wrote. A row of steps that was under way then has some of each, so the
 * line goes under it.
 */
export function firstNewRow(turns: readonly TurnView[], view: View, seen: string): string | null {
  const from = turns.findIndex((turn) => turn.items.some((item) => item.id === seen));
  if (from < 0) return null;
  const old = new Set<string>();
  for (const item of turns[from].items) {
    old.add(item.id);
    if (item.id === seen) break;
  }
  for (const turn of turns.slice(from)) {
    for (const row of turnRows(turn, view)) {
      // A job's card and where a message went stand under their turn, whatever came after the call.
      if (row.kind === 'note' || row.kind === 'user' || row.kind === 'job' || row.kind === 'sent') continue;
      const ids = row.kind === 'lookups' ? row.calls.map((call) => call.id) : [row.key];
      if (ids.every((id) => !old.has(id))) return row.key;
    }
  }
  return null;
}

/**
 * The item the "New" line goes after in thread `id`, or null: set as the
 * thread comes into view with a reply the user hasn't seen, and gone with
 * the next prompt or the next visit.
 */
export function useNewSince(id: string, turns: readonly TurnView[] | null): string | null {
  const [mark, setMark] = useState<{ item: string; turns: number } | null>(null);
  const latest = useRef(turns);
  latest.current = turns;
  const here = useRef(false);
  const arrive = useCallback(() => {
    if (here.current) return;
    here.current = true;
    const seen = seenStore().itemOf(id);
    const now = latest.current ?? [];
    setMark(seen && repliedSince(now, seen) ? { item: seen, turns: now.length } : null);
  }, [id]);
  const leave = useCallback(() => {
    if (!here.current) return;
    here.current = false;
    const last = lastSeen(latest.current ?? []);
    if (last) seenStore().sawItem(id, last);
  }, [id]);
  const loaded = turns !== null;
  useEffect(() => {
    if (!loaded) return;
    if (seenStore().isLooking()) arrive();
    window.addEventListener('focus', arrive);
    window.addEventListener('blur', leave);
    window.addEventListener('pagehide', leave);
    return () => {
      window.removeEventListener('focus', arrive);
      window.removeEventListener('blur', leave);
      window.removeEventListener('pagehide', leave);
      leave();
    };
  }, [loaded, arrive, leave]);
  return mark && turns && turns.length === mark.turns ? mark.item : null;
}
