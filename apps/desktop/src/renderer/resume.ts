// `/resume` with something after it, in a session's prompt box and on the New
// session page: `<id>` opens that session, as the TUI's, and `delete <id>`
// deletes it after the system's dialog, as from the session's menu.
import { call } from './bridge';

/** Run `/resume args`, opening a session by its id; rejects with why it couldn't. */
export async function resume(args: string, onResume: (id: string, archived: boolean) => void): Promise<void> {
  if (/^delete(\s|$)/.test(args)) {
    const target = args.slice('delete'.length).trim();
    if (!target) throw new Error('Give /resume delete the session id.');
    await window.koda.deleteSession(target);
    return;
  }
  // The listed session the id names, or starts. An archived one is shown to read.
  for (const archived of [false, true]) {
    const page = await call('session/list', { limit: 200, sortKey: 'updated_at', archived });
    const found = page.data.filter((s) => s.id === args || s.id.startsWith(args));
    if (found.length > 1) throw new Error(`More than one session starts ${args}.`);
    if (found.length) return onResume(found[0].id, archived);
  }
  // One that isn't listed, such as an old one.
  const { session } = await call('session/read', { sessionId: args }).catch(() => {
    throw new Error(`No session ${args}.`);
  });
  // Shown to read if the server doesn't open it, as an archived one.
  const readOnly = await call('session/resume', { sessionId: session.id }).then(
    () => false,
    () => true,
  );
  onResume(session.id, readOnly);
}
