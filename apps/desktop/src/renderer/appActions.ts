// What a thread's prompt box asks of the window as a whole: `/new` starts a
// thread and `/key` opens Settings, as Cmd+N and Cmd+, do. The window
// listens (`App.tsx`), so a pane needs no line to it.

export type AppAction = 'new' | 'settings' | 'keys' | 'search' | 'scheduled';

const EVENT = 'koda:app-action';

/** Ask the window for `action`. */
export function appAction(action: AppAction) {
  window.dispatchEvent(new CustomEvent<AppAction>(EVENT, { detail: action }));
}

/** Hear what panes ask of the window; returns the way to stop. */
export function onAppAction(listener: (action: AppAction) => void): () => void {
  const heard = (e: Event) => listener((e as CustomEvent<AppAction>).detail);
  window.addEventListener(EVENT, heard);
  return () => window.removeEventListener(EVENT, heard);
}
