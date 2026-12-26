// Values a thread's panes keep while the thread isn't on screen, outside
// the component tree, as `drafts.ts` keeps its prompt box: Changes' line
// comments not yet sent, the Files pane's open file with its edits. A pane
// makes its view again for each thread it shows, and Claude Code's panes
// are each thread's own, so switching away and back mustn't lose them.
// Each goes with its pane's tab, or with the thread (`sidePanels.ts`).
// What the user wrote is also stored (`stored.ts`), for after a restart.
import { type SetStateAction, useCallback, useSyncExternalStore } from 'react';
import type { Stored } from './stored';

export interface Kept<T> {
  /** Thread `id`'s value: the same object until it changes. */
  get(id: string): T;
  /** Change it; the empty value isn't kept. */
  set(id: string, change: SetStateAction<T>): void;
  /** Forget it. */
  drop(id: string): void;
  /** Thread `id`'s value in a component, and the way to change it. */
  use(id: string): [T, (change: SetStateAction<T>) => void];
}

const stores: Array<Kept<unknown>> = [];

/** A value kept per thread, `empty` until it is set; with `stored`, over a restart too. */
export function keptByThread<T>(empty: T, stored?: Stored<T>): Kept<T> {
  const values = new Map<string, T>(stored?.load());
  const watchers = new Map<string, Set<() => void>>();
  const notify = (id: string) => {
    for (const watcher of watchers.get(id) ?? []) watcher();
  };
  const watch = (id: string, watcher: () => void) => {
    const set = watchers.get(id) ?? new Set();
    set.add(watcher);
    watchers.set(id, set);
    return () => {
      set.delete(watcher);
      if (!set.size) watchers.delete(id);
    };
  };
  const store: Kept<T> = {
    get: (id) => (values.has(id) ? values.get(id)! : empty),
    set: (id, change) => {
      const before = store.get(id);
      const after = typeof change === 'function' ? (change as (now: T) => T)(before) : change;
      if (after === before) return;
      if (after === empty) values.delete(id);
      else values.set(id, after);
      stored?.save(values);
      notify(id);
    },
    drop: (id) => {
      if (!values.delete(id)) return;
      stored?.save(values);
      notify(id);
    },
    use: (id) => {
      const value = useSyncExternalStore(
        useCallback((watcher: () => void) => watch(id, watcher), [id]),
        () => store.get(id),
      );
      const set = useCallback((change: SetStateAction<T>) => store.set(id, change), [id]);
      return [value, set];
    },
  };
  stores.push(store as Kept<unknown>);
  return store;
}

/** Thread `id` was archived or deleted: everything kept for it goes. */
export function dropKept(id: string): void {
  for (const store of stores) store.drop(id);
}
