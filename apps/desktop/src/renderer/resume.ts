// `/resume` with something after it, in a thread's prompt box and on the New
// thread page: `<id>` opens that thread, as the TUI's, and `delete <id>`
// deletes it after the system's dialog, as from the thread's menu.
import { call } from './bridge';

/** Run `/resume args`, opening a thread by its id; rejects with why it couldn't. */
export async function resume(args: string, onResume: (id: string, archived: boolean) => void): Promise<void> {
  if (/^delete(\s|$)/.test(args)) {
    const target = args.slice('delete'.length).trim();
    if (!target) throw new Error('Give /resume delete the thread id.');
    await window.koda.deleteThread(target);
    return;
  }
  // The listed thread the id names, or starts. An archived one is shown to read.
  for (const archived of [false, true]) {
    const page = await call('thread/list', { limit: 200, sortKey: 'updated_at', archived });
    const found = page.data.filter((s) => s.id === args || s.id.startsWith(args));
    if (found.length > 1) throw new Error(`More than one thread starts ${args}.`);
    if (found.length) return onResume(found[0].id, archived);
  }
  // One that isn't listed, such as an old one.
  const { thread } = await call('thread/read', { threadId: args }).catch(() => {
    throw new Error(`No thread ${args}.`);
  });
  // Shown to read if the server doesn't open it, as an archived one.
  const readOnly = await call('thread/resume', { threadId: thread.id }).then(
    () => false,
    () => true,
  );
  onResume(thread.id, readOnly);
}
