// What a Settings page shows from the main process: the answer to its first
// question, and then to each change made there.
import { useEffect, useRef, useState } from 'react';

/**
 * `load`'s answer, the last error, and what runs an action that answers with it
 * anew; `meanwhile` shows until that answer comes. Loaded again for another `key` and,
 * with `onReturn`, as the user comes back from another app, such as System Settings.
 */
export function useAnswer<T>(load: () => Promise<T>, key: string, onReturn = false): [T | null, string | null, (action: () => Promise<T>, meanwhile?: T) => void] {
  const [answer, setAnswer] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const asked = useRef(0);
  const run = (action: () => Promise<T>, meanwhile?: T) => {
    setError(null);
    if (meanwhile !== undefined) setAnswer(meanwhile);
    const at = ++asked.current;
    action().then(
      // A later action's answer is newer.
      (now) => at === asked.current && setAnswer(now),
      (e: unknown) => {
        setError(e instanceof Error ? e.message : String(e));
        // What was shown meanwhile didn't come about.
        if (meanwhile !== undefined && at === asked.current) setAnswer(answer);
      },
    );
  };
  // Again only for another `key`.
  useEffect(() => run(load), [key]);
  useEffect(() => {
    if (!onReturn) return;
    const again = () => run(load);
    window.addEventListener('focus', again);
    return () => window.removeEventListener('focus', again);
  }, [key, onReturn]);
  return [answer, error, run];
}
