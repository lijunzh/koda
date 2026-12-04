// What the server says that belongs to no session: a config file's
// problems (`configWarning`), a warning about no session (a Claude model
// this Koda doesn't support yet), and how an MCP sign-in ended. The TUI
// prints these as lines; the window shows them in a banner over the panes
// until they are dismissed. A session's own warnings and errors show in its
// conversation (`transcript.ts`).
import type { RpcMessage } from './bridge';

export interface ServerNote {
  /** Its text, which is also what tells two apart. */
  text: string;
  tone: 'warn' | 'ok';
  /** More about it, shown under it: a config warning's details. */
  details?: string;
}

export interface ServerNotes {
  shown: ServerNote[];
  /** Texts dismissed: said again, they stay hidden for the app's run. */
  dismissed: ReadonlySet<string>;
}

export const NO_NOTES: ServerNotes = { shown: [], dismissed: new Set() };

/** The notes `batch` adds; the same state if it adds none. */
export function withServerNotes(state: ServerNotes, batch: readonly RpcMessage[]): ServerNotes {
  let shown: ServerNote[] | null = null;
  const add = (note: ServerNote) => {
    const all = shown ?? state.shown;
    if (state.dismissed.has(note.text) || all.some((n) => n.text === note.text)) return;
    shown = [...all, note];
  };
  for (const message of batch) {
    const p = message.params as Record<string, unknown> | undefined;
    if (!p) continue;
    if (message.method === 'configWarning') {
      const path = p.path as string | null | undefined;
      add({
        tone: 'warn',
        text: path ? `${p.summary as string} (${path})` : (p.summary as string),
        details: (p.details as string | null | undefined) ?? undefined,
      });
    } else if (message.method === 'warning' && !p.sessionId) {
      add({ tone: 'warn', text: p.message as string });
    } else if (message.method === 'mcpServer/oauthLogin/completed') {
      const name = p.name as string;
      const error = p.error as string | null | undefined;
      add(
        p.success
          ? { tone: 'ok', text: `Signed in to ${name}.` }
          : { tone: 'warn', text: error ? `Signing in to ${name} failed: ${error}` : `Signing in to ${name} failed.` },
      );
    }
  }
  return shown ? { ...state, shown } : state;
}

/** `state` without the note `text`, kept hidden if it comes again. */
export function dismissed(state: ServerNotes, text: string): ServerNotes {
  return { shown: state.shown.filter((n) => n.text !== text), dismissed: new Set([...state.dismissed, text]) };
}
