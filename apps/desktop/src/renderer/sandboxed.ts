// Whether Koda has a sandbox on this machine, for the words that say where a
// command runs: without bubblewrap on Linux, or when Koda itself was started
// in a sandbox on a Mac, it has none.
import { useEffect, useState } from 'react';
import { call } from './bridge';
import { useReconnects } from './reconnects';

/** Whether commands can run in a sandbox; true until the server says otherwise. */
export function useSandbox(): boolean {
  const [available, setAvailable] = useState(true);
  const reconnects = useReconnects();
  useEffect(() => {
    let shown = true;
    call('state/read', {}).then(
      (state) => shown && setAvailable(state.sandbox.available),
      () => {},
    );
    return () => {
      shown = false;
    };
  }, [reconnects]);
  return available;
}
