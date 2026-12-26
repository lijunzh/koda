// `/resume` with something after it, in a session's prompt box and on the New
// session page: `<id>` opens that session, as the TUI's, and `delete <id>`
// deletes it after the system's dialog, as from the session's menu.
import type { Session } from '../protocol/types.gen';
import { call } from './bridge';

/** Run `/resume args`; rejects with why it couldn't. */
export async function resume(args: string, onOpen: (session: Session) => void): Promise<void> {
  if (/^delete(\s|$)/.test(args)) {
    const target = args.slice('delete'.length).trim();
    if (!target) throw new Error('Give /resume delete the session id.');
    await window.koda.deleteSession(target);
    return;
  }
  // A shortened id: the listed session it starts.
  const whole = await call('session/read', { sessionId: args }).then(
    (answer) => answer.session.id,
    async () => {
      const page = await call('session/list', { limit: 200, sortKey: 'updated_at' });
      const found = page.data.filter((s) => s.id.startsWith(args));
      if (found.length !== 1) throw new Error(found.length ? `More than one session starts ${args}.` : `No session ${args}.`);
      return found[0].id;
    },
  );
  // Opened on the server, with its turns: `onOpen` shows the session as it is given.
  onOpen((await call('session/resume', { sessionId: whole })).session);
}
