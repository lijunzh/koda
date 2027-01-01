// What a thread's menu offers, in the sidebar and on a project's page.
import type { Project, Thread } from '../protocol/types.gen';
import { call } from './bridge';
import { reason } from './jobs';
import type { Entry } from './Menu';
import type { ListedThread } from './threads';

export interface ThreadMenuDeps {
  projects: readonly Project[] | null;
  /** Whether it can open in a new pane. */
  canSplit(thread: ListedThread): boolean;
  onOpen(id: string, beside: boolean): void;
  /** Open a thread the server just made (a fork). */
  onOpenThread(thread: Thread): void;
  onRename(thread: ListedThread): void;
  /** What an action said when it failed; null as a new one starts. */
  onError(message: string | null): void;
}

export function threadEntries(thread: ListedThread, deps: ThreadMenuDeps): Entry[] {
  const failed = (e: unknown) => deps.onError(reason(e));
  const run = (action: Promise<unknown>) => {
    deps.onError(null);
    void action.catch(failed);
  };
  const move = (projectId: string) => run(call('thread/metadata/update', { threadId: thread.id, projectId }));
  const projects = deps.projects ?? [];
  return [
    { type: 'item', id: 'open', label: 'Open', onPick: () => deps.onOpen(thread.id, false) },
    {
      type: 'item',
      id: 'split',
      label: 'Open in split view',
      disabled: !deps.canSplit(thread),
      onPick: () => deps.onOpen(thread.id, true),
    },
    { type: 'separator' },
    { type: 'item', id: 'rename', label: 'Rename', onPick: () => deps.onRename(thread) },
    {
      type: 'item',
      id: 'fork',
      label: 'Fork',
      onPick: () => run(call('thread/fork', { threadId: thread.id }).then((answer) => deps.onOpenThread(answer.thread))),
    },
    ...(projects.length
      ? [
          {
            type: 'submenu',
            id: 'project',
            label: 'Move to project',
            entries: [
              ...projects.map(
                (p): Entry => ({ type: 'item', id: p.id, label: p.name, checked: p.id === thread.projectId, onPick: () => move(p.id) }),
              ),
              ...(thread.projectId ? ([{ type: 'separator' }, { type: 'item', id: 'none', label: 'No project', onPick: () => move('') }] as Entry[]) : []),
            ],
          } as Entry,
        ]
      : []),
    { type: 'separator' },
    {
      type: 'item',
      id: 'archive',
      label: 'Archive',
      // Through the main process: a worktree with changes asks first.
      onPick: () => run(window.koda.archiveThread(thread.id)),
    },
    { type: 'item', id: 'delete', label: 'Delete', danger: true, onPick: () => run(window.koda.deleteThread(thread.id)) },
  ];
}
