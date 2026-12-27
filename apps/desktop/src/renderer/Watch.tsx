// Hearing of changes on disk in the thread's folder, as Codex's `fs/watch`.
import { useEffect, useRef } from 'react';
import { useReconnects } from './reconnects';

/**
 * Calls `onChange` when `path` ('' is the thread's folder) changes on disk:
 * a folder's entries, or the file. One per path watched; renders nothing.
 */
export function Watch({ threadId, path, onChange }: { threadId: string; path: string; onChange(): void }) {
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
        else watchId = id;
      },
      () => {},
    );
    return () => {
      gone = true;
      stop();
      if (watchId) void window.koda.filesUnwatch(watchId).catch(() => {});
    };
  }, [threadId, path, reconnects]);
  return null;
}
