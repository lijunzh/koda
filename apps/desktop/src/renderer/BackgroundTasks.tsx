// The Background tasks pane, laid out as Claude Code's (from Lijun's
// screenshots, 2026-11-29): the session's background work in groups,
// "Running" and "Finished" with their counts, one row a task with how long
// it ran at the right ("Failed" in red for one that failed); a row opens to
// show the whole command, its folder and how it ended, with Stop while it
// runs. Ten finished at first, then "Show more". The trash at the tab
// row's right clears the finished.
//
// Koda's server lists only what still runs (commands, and sub-agents the
// model sent to the background), so what finished is kept here, while the
// app runs: a task that leaves the list has finished, with the exit code
// `session/backgroundTerminals/exited` gave, or stopped from here. The
// session's view keeps watching (`useBackgroundTracking`) whether the pane
// is open or not.
import { useEffect, useState, useSyncExternalStore } from 'react';
import type { BackgroundTerminalsListResponse } from '../protocol/types.gen';
import { call, type RpcMessage } from './bridge';
import { ChevronDownIcon, ChevronRightIcon, TrashIcon } from './Icons';
import { workedFor } from './transcript';

/** A task, running or finished, as a row shows it. */
export interface Task {
  id: string;
  /** What the row says: the command, or the agent and its task. */
  title: string;
  kind: 'command' | 'agent';
  /** The whole command or prompt, and the folder, when the row opens. */
  detail: string;
  cwd?: string;
  agentName?: string;
  startedAt: number;
}

export interface FinishedTask extends Task {
  endedAt: number;
  /** How it ended: an exit code, stopped from here, or gone from the list. */
  ending: { kind: 'exit'; code: number | null } | { kind: 'stopped' } | { kind: 'done' };
}

/** Whether a finished task failed: a non-zero exit, or ended by a signal. */
export function failed(task: FinishedTask): boolean {
  return task.ending.kind === 'exit' && task.ending.code !== 0;
}

/** What a finished task's row says at the right. */
export function endLabel(task: FinishedTask): string {
  if (failed(task)) return 'Failed';
  if (task.ending.kind === 'stopped') return 'Stopped';
  return workedFor(task.endedAt - task.startedAt);
}

/** The running tasks in a `session/backgroundTerminals/list` answer. */
export function runningTasks(list: BackgroundTerminalsListResponse | null): Task[] {
  if (!list) return [];
  return [
    ...list.data.map(
      (t): Task => ({ id: t.processId, title: t.command, kind: 'command', detail: t.command, cwd: t.cwd, startedAt: t.startedAt }),
    ),
    ...(list.agents ?? []).map(
      (a): Task => ({
        id: a.agentId,
        title: `${a.agentName}: ${a.prompt.split('\n')[0]}`,
        kind: 'agent',
        detail: a.prompt,
        agentName: a.agentName,
        startedAt: a.startedAt,
      }),
    ),
  ];
}

/** A session's background work: what runs now, and what finished, newest first. */
export interface Tasks {
  running: Task[];
  finished: FinishedTask[];
}

// By session, kept while the app runs.
const bySession = new Map<string, Tasks>();
const watchers = new Set<() => void>();
const NONE: Tasks = { running: [], finished: [] };

function set(sessionId: string, tasks: Tasks) {
  bySession.set(sessionId, tasks);
  for (const watch of watchers) watch();
}

/** The list now has `running`: the tasks that left it finished, ending as `endings` say. */
export function update(sessionId: string, running: Task[], endings: ReadonlyMap<string, FinishedTask['ending']>, now = Date.now()) {
  const before = bySession.get(sessionId) ?? NONE;
  const ids = new Set(running.map((t) => t.id));
  const ended = before.running
    .filter((t) => !ids.has(t.id))
    .map((t): FinishedTask => ({ ...t, endedAt: now, ending: endings.get(t.id) ?? { kind: 'done' } }));
  set(sessionId, { running, finished: [...ended, ...before.finished] });
}

/** What the session has now. */
export function tasksOf(sessionId: string): Tasks {
  return bySession.get(sessionId) ?? NONE;
}

export function clearFinished(sessionId: string) {
  set(sessionId, { ...(bySession.get(sessionId) ?? NONE), finished: [] });
}

export function useTasks(sessionId: string): Tasks {
  return useSyncExternalStore(
    (watch) => {
      watchers.add(watch);
      return () => void watchers.delete(watch);
    },
    () => bySession.get(sessionId) ?? NONE,
  );
}

/** How the session's tasks ended, as the server said or this window did, by id. */
const endingsBySession = new Map<string, Map<string, FinishedTask['ending']>>();
function endings(sessionId: string) {
  let map = endingsBySession.get(sessionId);
  if (!map) endingsBySession.set(sessionId, (map = new Map()));
  return map;
}

/** Read the list again, now. */
function refresh(sessionId: string) {
  call('session/backgroundTerminals/list', { sessionId }).then(
    (list) => update(sessionId, runningTasks(list), endings(sessionId)),
    () => {},
  );
}

/** Stop a running task from here: it finishes as stopped. */
export function stopTask(sessionId: string, task: Task) {
  endings(sessionId).set(task.id, { kind: 'stopped' });
  void call('session/backgroundTerminals/terminate', { sessionId, processId: task.id }).finally(() => refresh(sessionId));
}

/**
 * Keep the session's tasks current while it is open: read at once, and
 * again when a turn or an item ends or a background process exits.
 */
export function useBackgroundTracking(sessionId: string, enabled: boolean) {
  useEffect(() => {
    if (!enabled) return;
    refresh(sessionId);
    return window.koda.onMessages((batch: RpcMessage[]) => {
      let mine = false;
      for (const m of batch) {
        const p = m.params as { sessionId?: string; data?: Array<{ processId: string; exitCode?: number | null }> } | undefined;
        if (p?.sessionId !== sessionId) continue;
        if (m.method === 'session/backgroundTerminals/exited') {
          for (const exit of p.data ?? []) endings(sessionId).set(exit.processId, { kind: 'exit', code: exit.exitCode ?? null });
        }
        if (m.method === 'item/completed' || m.method === 'turn/completed' || m.method === 'session/backgroundTerminals/exited') mine = true;
      }
      if (mine) refresh(sessionId);
    });
  }, [sessionId, enabled]);
}

/** The trash at the tab row's right, while Background tasks is in front. */
export function ClearFinished({ sessionId }: { sessionId: string }) {
  const { finished } = useTasks(sessionId);
  return (
    <button
      className="icon-button"
      aria-label="Clear finished tasks"
      title="Clear finished tasks"
      disabled={!finished.length}
      onClick={() => clearFinished(sessionId)}
    >
      <TrashIcon />
    </button>
  );
}

const SHOWN = 10;

export function BackgroundTasks({ sessionId }: { sessionId: string }) {
  const { running, finished } = useTasks(sessionId);
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const [groups, setGroups] = useState({ running: true, finished: true });
  const [shown, setShown] = useState(SHOWN);
  const now = useClock(running.length > 0);

  const stop = (task: Task) => stopTask(sessionId, task);
  const toggle = (id: string) =>
    setOpen((now) => {
      const next = new Set(now);
      if (!next.delete(id)) next.add(id);
      return next;
    });

  if (!running.length && !finished.length) {
    return <p className="review-empty">Nothing is running in the background.</p>;
  }
  const row = (task: Task, right: string, bad: boolean, live: boolean) => {
    const opened = open.has(task.id);
    return (
      <li key={task.id} className="task" data-testid="background-task">
        <button className="task-row" aria-expanded={opened} onClick={() => toggle(task.id)}>
          <span className="chevron" aria-hidden>
            {opened ? <ChevronDownIcon size={14} /> : <ChevronRightIcon size={14} />}
          </span>
          <span className="task-title">{task.title}</span>
          <span className={bad ? 'task-time failed' : 'task-time'}>{right}</span>
        </button>
        {opened && (
          <div className="task-detail">
            <code>{task.detail}</code>
            {task.cwd && <p className="meta">in {task.cwd}</p>}
            {live && <button onClick={() => stop(task)}>Stop</button>}
          </div>
        )}
      </li>
    );
  };
  return (
    <div className="tasks" data-testid="background-pane">
      {running.length > 0 && (
        <section>
          <button className="task-group" aria-expanded={groups.running} onClick={() => setGroups({ ...groups, running: !groups.running })}>
            {groups.running ? <ChevronDownIcon size={14} /> : <ChevronRightIcon size={14} />} Running {running.length}
          </button>
          {groups.running && <ul>{running.map((t) => row(t, workedFor(Math.max(0, now - t.startedAt)), false, true))}</ul>}
        </section>
      )}
      {finished.length > 0 && (
        <section>
          <button className="task-group" aria-expanded={groups.finished} onClick={() => setGroups({ ...groups, finished: !groups.finished })}>
            {groups.finished ? <ChevronDownIcon size={14} /> : <ChevronRightIcon size={14} />} Finished {finished.length}
          </button>
          {groups.finished && (
            <>
              <ul>{finished.slice(0, shown).map((t) => row(t, endLabel(t), failed(t), false))}</ul>
              {finished.length > shown && (
                <button className="task-more" onClick={() => setShown(shown + SHOWN)}>
                  Show more
                </button>
              )}
            </>
          )}
        </section>
      )}
    </div>
  );
}

/** The time now, ticking each second while `on`. */
function useClock(on: boolean): number {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    if (!on) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [on]);
  return now;
}
