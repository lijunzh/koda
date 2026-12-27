// Hearing of changes on disk in the thread's folder, as Codex's `fs/watch`.
import { createContext, type ReactNode, useEffect, useMemo, useRef, useState } from 'react';
import { useReconnects } from './reconnects';

/**
 * Calls `onChange` when `path` ('' is the thread's folder) changes on disk:
 * a folder's entries, or the file. One per path watched; renders nothing.
 * With `atStart`, also once it is watched: it may have changed just before.
 */
export function Watch({ threadId, path, onChange, atStart = false }: { threadId: string; path: string; onChange(): void; atStart?: boolean }) {
  const latest = useRef(onChange);
  latest.current = onChange;
  // The server ends a connection's watches with it: watch again after a
  // reconnect, and read again what may have changed meanwhile.
  const reconnects = useReconnects();
  useEffect(() => {
    let watchId: string | null = null;
    let gone = false;
    if (reconnects > 0) latest.current();
    const stop = window.koda.onMessages((batch) => {
      if (!watchId) return;
      const ours = batch.some(
        (m) => m.method === 'fs/changed' && (m.params as { watchId?: unknown } | undefined)?.watchId === watchId,
      );
      if (ours) latest.current();
    });
    window.koda.filesWatch({ threadId, path }).then(
      (id) => {
        if (gone) void window.koda.filesUnwatch(id).catch(() => {});
        else {
          watchId = id;
          if (atStart) latest.current();
        }
      },
      () => {},
    );
    return () => {
      gone = true;
      stop();
      if (watchId) void window.koda.filesUnwatch(watchId).catch(() => {});
    };
  }, [threadId, path, reconnects, atStart]);
  return null;
}

/** Hear of changes to a file near the part on screen, until the answer is called. */
export const WatchFile = createContext<(path: string, onChange: () => void) => () => void>(() => () => {});

/** So many files at once, those asked for last: the system has a limit for all programs together. */
const MAX_WATCHED = 64;

/** Watches the files that `children` ask for through [`WatchFile`]: each once, however often it is shown. Past the limit, a change is heard when the window comes back. */
export function Watches({ threadId, children }: { threadId: string; children: ReactNode }) {
  const [paths, setPaths] = useState<readonly string[]>([]);
  const heard = useRef(new Map<string, Set<() => void>>());
  const add = useMemo(
    () => (path: string, onChange: () => void) => {
      const all = heard.current;
      if (!all.has(path)) all.set(path, new Set());
      all.get(path)!.add(onChange);
      setPaths([...all.keys()]);
      return () => {
        const those = all.get(path);
        those?.delete(onChange);
        if (those?.size === 0) all.delete(path);
        setPaths([...all.keys()]);
      };
    },
    [],
  );
  const many = paths.length > MAX_WATCHED;
  // In the window the pane is drawn in, which may be one of its own.
  const here = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    const win = here.current?.ownerDocument.defaultView;
    if (!many || !win) return;
    const back = () => heard.current.forEach((those) => those.forEach((tell) => tell()));
    win.addEventListener('focus', back);
    return () => win.removeEventListener('focus', back);
  }, [many]);
  return (
    <WatchFile.Provider value={add}>
      <span ref={here} hidden />
      {paths.slice(-MAX_WATCHED).map((path) => (
        <Watch key={path} atStart threadId={threadId} path={path} onChange={() => heard.current.get(path)?.forEach((tell) => tell())} />
      ))}
      {children}
    </WatchFile.Provider>
  );
}
