// What the user wrote and hasn't sent, stored by thread for when the app
// opens again: quitting, an update's restart and a crash lost it. The page's
// storage holds it, as the Instructions window's text (`InstructionsDialog`).

/** Values by thread, over a restart. */
export interface Stored<T> {
  load(): Array<[string, T]>;
  /** Store them once writing rests. */
  save(values: ReadonlyMap<string, T>): void;
}

/** How long writing rests before it is stored. */
const STORE_AFTER_MS = 300;
/** The threads stored, the ones written in last: a thread deleted elsewhere while the app was closed never says so. */
const MOST = 100;

/** Values stored under `key`, each as `keep` makes it: null for one with nothing to store. */
export function storedByThread<T>(key: string, keep: (value: T) => T | null, storage = pageStorage()): Stored<T> {
  let waiting: { timer: ReturnType<typeof setTimeout>; write(): void } | null = null;
  // The page goes: what waits is stored now.
  globalThis.addEventListener?.('pagehide', () => {
    if (!waiting) return;
    clearTimeout(waiting.timer);
    waiting.write();
  });
  return {
    load: () => {
      try {
        const found = JSON.parse(storage?.getItem(key) ?? '[]') as unknown;
        return Array.isArray(found) ? (found as Array<[string, T]>) : [];
      } catch {
        return [];
      }
    },
    save: (values) => {
      if (!storage) return;
      if (waiting) clearTimeout(waiting.timer);
      const write = () => {
        waiting = null;
        const kept = [...values].flatMap(([id, value]): Array<[string, T]> => {
          const it = keep(value);
          return it === null ? [] : [[id, it]];
        });
        try {
          if (kept.length) storage.setItem(key, JSON.stringify(kept.slice(-MOST)));
          else storage.removeItem(key);
        } catch {
          // Too much to store: kept until the app closes, as before.
        }
      };
      waiting = { timer: setTimeout(write, STORE_AFTER_MS), write };
    },
  };
}

function pageStorage(): Storage | undefined {
  try {
    return globalThis.localStorage;
  } catch {
    return undefined;
  }
}
