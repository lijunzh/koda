// How many times the app has got its connection to Koda's server back.
//
// The server ties a session's subscription, a Files watch and a terminal's
// shell to the connection that made them, and drops them with it. So each
// place that holds one does it again when this goes up: an open pane joins
// its session again (the server then resends the requests still waiting, as
// it does for any join), a watch watches again, and a terminal says its
// shell ended. As Codex's TUI resumes its threads after it reconnects.
import { createContext, useContext } from 'react';

export const Reconnects = createContext(0);

/** How many times the connection has come back: 0 until it first does. */
export function useReconnects(): number {
  return useContext(Reconnects);
}
