// The Background tasks pane, laid out as Claude Code's (as of
// 2026-11-29): the session's background work in groups,
// "Running" and "Finished" with their counts, one row a task with how long
// it ran at the right ("Failed" in red for one that failed); a row opens to
// show the command, its folder and what it printed, live while it runs, with
// Stop. Ten finished at first, then "Show more". The trash at the tab
// row's right clears the finished.
//
// Koda's server lists only what still runs (commands, and sub-agents the
// model sent to the background), so what finished is kept here, while the
// app runs: a task that leaves the list has finished, with the exit code
// `session/backgroundTerminals/exited` gave, the status an agent's
// `agentEnded` gave, or stopped from here. A command's exit is sent with the
// turn that tells the model of it, so it can come after the list that
// dropped the command: the finished row takes it then. The server sends the whole list
// each time it changes (`session/backgroundTerminals/changed`), as Claude
// Code's `background_tasks_changed` carries its live set, and once more to
// a window that joins the session; the app lists it itself only when it
// opens the session or gets its connection back. The session's view keeps
// watching (`useBackgroundTracking`) whether the pane is open or not.
// The Activity panel's Background card (`BackgroundCard`) shows the same tasks.
import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import type {
  BackgroundAgentEndedNotification,
  BackgroundTerminalsChangedNotification,
  BackgroundTerminalsExitedNotification,
  BackgroundTerminalsListResponse,
  BackgroundTerminalsReadResponse,
  TrustMode,
} from '../protocol/types.gen';
import { call, type RpcMessage } from './bridge';
import { useReconnects } from './reconnects';
import { ChevronDownIcon, ChevronRightIcon, StopIcon, TrashIcon } from './Icons';
import { workedFor } from './transcript';
import { EmptyPane } from './EmptyPane';

/** A task, running or finished, as a row shows it. */
export interface Task {
  id: string;
  /** What the row says: what the command does in the model's words, else its first line; or the agent and its task. */
  title: string;
  kind: 'command' | 'agent';
  /** The whole command or prompt, and the folder, when the row opens. */
  detail: string;
  cwd?: string;
  agentName?: string;
  startedAt: number;
  /** An agent's own session, where its runs are turns, once it has one. */
  sessionId?: string | null;
  /** A blocking sub-agent's, from the conversation: the turn waits on it. */
  blocking?: boolean;
  /**
   * A background agent's: the mode its next call runs in, the session's
   * when that is stricter than its own (a switch to Plan reaches it).
   */
  mode?: TrustMode;
}

/** What a background agent's row says of its mode. */
export function modeLabel(mode: TrustMode): string {
  return mode === 'plan' ? 'Plan' : 'Auto';
}

export interface FinishedTask extends Task {
  endedAt: number;
  /**
   * How it ended: an exit code, stopped (from here, or as the server said of
   * an agent), an agent's run that failed, or gone from the list.
   */
  ending: { kind: 'exit'; code: number | null } | { kind: 'stopped' } | { kind: 'failed' } | { kind: 'done' };
}

/** Whether a finished task failed: a non-zero exit, ended by a signal, or an agent's error. */
export function failed(task: FinishedTask): boolean {
  return (task.ending.kind === 'exit' && task.ending.code !== 0) || task.ending.kind === 'failed';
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
      (t): Task => ({
        id: t.processId,
        title: t.description || t.command.trim().split('\n')[0],
        kind: 'command',
        detail: t.command,
        cwd: t.cwd,
        startedAt: t.startedAt,
      }),
    ),
    ...(list.agents ?? []).map(
      (a): Task => ({
        id: a.agentId,
        title: `${a.agentName}: ${a.prompt.split('\n')[0]}`,
        kind: 'agent',
        detail: a.prompt,
        agentName: a.agentName,
        startedAt: a.startedAt,
        sessionId: a.sessionId ?? null,
        mode: a.mode,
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
  // An agent that goes on with a new prompt starts again under its id, and
  // hasn't ended; a process's id with another start is another process.
  const same = (t: Task) => (t.kind === 'agent' ? t.id : rowKey(t));
  const still = new Set(running.map(same));
  const ended = before.running
    .filter((t) => !t.blocking && !still.has(same(t)))
    .map((t): FinishedTask => ({ ...t, endedAt: now, ending: endings.get(t.id) ?? { kind: 'done' } }));
  const blocking = before.running.filter((t) => t.blocking);
  set(sessionId, { running: [...blocking, ...running], finished: [...ended, ...before.finished] });
}

/**
 * The blocking sub-agents running now, as the conversation has them: they
 * are listed with the background work, as Claude Code's tasks pane lists a
 * session's sub-agents, and finish when their call does.
 */
export function updateBlocking(sessionId: string, blocking: Task[], now = Date.now()) {
  const before = bySession.get(sessionId) ?? NONE;
  const was = before.running.filter((t) => t.blocking);
  const ids = new Set(blocking.map((t) => t.id));
  if (was.length === blocking.length && was.every((t, i) => t.id === blocking[i].id && t.sessionId === blocking[i].sessionId)) {
    return;
  }
  const ended = was
    .filter((t) => !ids.has(t.id))
    .map((t): FinishedTask => ({ ...t, endedAt: now, ending: { kind: 'done' } }));
  const listed = before.running.filter((t) => !t.blocking);
  set(sessionId, { running: [...blocking, ...listed], finished: [...ended, ...before.finished] });
}

/** What the session has now. */
export function tasksOf(sessionId: string): Tasks {
  return bySession.get(sessionId) ?? NONE;
}

/**
 * Exits that came after the list dropped their commands: a row filed as
 * having run its time takes the exit it had.
 */
function lateEndings(sessionId: string, late: ReadonlyMap<string, FinishedTask['ending']>) {
  const before = bySession.get(sessionId);
  const filed = (t: FinishedTask) => t.ending.kind === 'done' && late.has(t.id);
  if (!before?.finished.some(filed)) return;
  set(sessionId, { ...before, finished: before.finished.map((t) => (filed(t) ? { ...t, ending: late.get(t.id)! } : t)) });
}

export function clearFinished(sessionId: string) {
  set(sessionId, { ...(bySession.get(sessionId) ?? NONE), finished: [] });
}

function watchStore(watch: () => void) {
  watchers.add(watch);
  return () => void watchers.delete(watch);
}

export function useTasks(sessionId: string): Tasks {
  return useSyncExternalStore(watchStore, () => bySession.get(sessionId) ?? NONE);
}

/** The rows open in each session's Background tasks, by `rowKey`. */
const openRows = new Map<string, ReadonlySet<string>>();
const NO_ROWS: ReadonlySet<string> = new Set();
/** What was last picked in each session's Activity panel, until Background tasks has shown it. */
interface Pick {
  /** Its row; null for what finished. */
  row: string | null;
  shown: boolean;
}
const picks = new Map<string, Pick>();

/** A task's row: a process's id can come back in a long session, for another command. */
export function rowKey(task: Task): string {
  return `${task.id}@${task.startedAt}`;
}

/** Whether a later task of the session took `task`'s id: the server answers for that one. */
export function replaced(task: Task, { running, finished }: Tasks): boolean {
  return [...running, ...finished].some((t) => t.id === task.id && t.startedAt > task.startedAt);
}

export function openRowsOf(sessionId: string): ReadonlySet<string> {
  return openRows.get(sessionId) ?? NO_ROWS;
}

function setRow(sessionId: string, row: string, open: boolean) {
  const next = new Set(openRowsOf(sessionId));
  if (open) next.add(row);
  else next.delete(row);
  openRows.set(sessionId, next);
  for (const watch of watchers) watch();
}

/** Show `task` in Background tasks, its row open, or what finished: it was picked in the Activity panel. */
export function showTask(sessionId: string, task: Task | null) {
  picks.set(sessionId, { row: task && rowKey(task), shown: false });
  if (task) setRow(sessionId, rowKey(task), true);
  else for (const watch of watchers) watch();
}

/** How the session's tasks ended, as the server said or this window did, by id. */
const endingsBySession = new Map<string, Map<string, FinishedTask['ending']>>();
function endings(sessionId: string) {
  let map = endingsBySession.get(sessionId);
  if (!map) endingsBySession.set(sessionId, (map = new Map()));
  return map;
}

/** Take the server's list, `running`. How an id's last task ended says nothing of a new one with that id. */
function take(sessionId: string, running: Task[], now = Date.now()) {
  const before = new Set(tasksOf(sessionId).running.map(rowKey));
  update(sessionId, running, endings(sessionId), now);
  for (const t of running) if (!before.has(rowKey(t))) endings(sessionId).delete(t.id);
}

/** Read the list now: once as the session opens, or the connection comes back. */
function refresh(sessionId: string) {
  call('session/backgroundTerminals/list', { sessionId }).then(
    (list) => take(sessionId, runningTasks(list)),
    () => {},
  );
}

/** Stop a running task from here: it finishes as stopped, when the server's list drops it. */
export function stopTask(sessionId: string, task: Task) {
  endings(sessionId).set(task.id, { kind: 'stopped' });
  void call('session/backgroundTerminals/terminate', { sessionId, processId: task.id }).catch(() => {});
}

/**
 * Take what the server says of session `sessionId`'s background work from
 * `batch`: how processes exited and agents ended, then each whole list,
 * which replaces what was running. The server sends an agent's end before
 * the list that drops it, as Claude Code does; a command's exit comes with
 * the turn that tells the model, before or after that list.
 */
export function applyMessages(sessionId: string, batch: RpcMessage[], now = Date.now()) {
  for (const m of batch) {
    if ((m.params as { sessionId?: string } | undefined)?.sessionId !== sessionId) continue;
    if (m.method === 'session/backgroundTerminals/exited') {
      const exited = m.params as BackgroundTerminalsExitedNotification;
      const late = new Map<string, FinishedTask['ending']>();
      for (const exit of exited.data) late.set(exit.processId, { kind: 'exit', code: exit.exitCode ?? null });
      for (const [id, ending] of late) endings(sessionId).set(id, ending);
      lateEndings(sessionId, late);
    } else if (m.method === 'session/backgroundTerminals/agentEnded') {
      const ended = m.params as BackgroundAgentEndedNotification;
      endings(sessionId).set(ended.agentId, ended.status === 'completed' ? { kind: 'done' } : { kind: ended.status });
    } else if (m.method === 'session/backgroundTerminals/changed') {
      take(sessionId, runningTasks(m.params as BackgroundTerminalsChangedNotification), now);
    }
  }
}

/**
 * Keep the session's tasks current while it is open: listed once as it
 * opens and each time the connection comes back, then kept by the server's
 * `changed`, `exited` and `agentEnded`. Nothing is asked again on its own
 * events.
 */
export function useBackgroundTracking(sessionId: string, enabled: boolean) {
  const reconnects = useReconnects();
  useEffect(() => {
    if (!enabled) return;
    refresh(sessionId);
    return window.koda.onMessages((batch: RpcMessage[]) => applyMessages(sessionId, batch));
  }, [sessionId, enabled, reconnects]);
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

interface Props {
  sessionId: string;
  /** Open an agent's run in the sub-agent pane, as Claude Code's tasks pane does. */
  onOpenAgent?(task: Task): void;
}

export function BackgroundTasks({ sessionId, onOpenAgent }: Props) {
  const tasks = useTasks(sessionId);
  const { running, finished } = tasks;
  const open = useSyncExternalStore(watchStore, () => openRowsOf(sessionId));
  const [groups, setGroups] = useState({ running: true, finished: true });
  const [shown, setShown] = useState(SHOWN);
  const now = useClock(running.length > 0);

  const stop = (task: Task) => stopTask(sessionId, task);
  const toggle = (task: Task) => setRow(sessionId, rowKey(task), !open.has(rowKey(task)));
  // What was picked in the Activity panel is brought to the top, once, its
  // group unfolded first.
  const pick = useSyncExternalStore(watchStore, () => picks.get(sessionId));
  const list = useRef<HTMLUListElement>(null);
  useEffect(() => {
    if (!pick || pick.shown) return;
    const group = pick.row === null || finished.some((t) => rowKey(t) === pick.row) ? 'finished' : 'running';
    if (!groups[group]) return setGroups({ ...groups, [group]: true });
    pick.shown = true;
    const rows = [...(list.current?.children ?? [])] as HTMLElement[];
    rows.find((li) => li.dataset.row === (pick.row ?? 'finished'))?.scrollIntoView({ block: 'start' });
  }, [pick, groups, finished]);

  if (!running.length && !finished.length) {
    return <EmptyPane title="Nothing is running in the background." />;
  }
  const row = (task: Task, right: string, bad: boolean, live: boolean) => {
    // An agent with a session opens it; anything else opens in place.
    const agent = task.kind === 'agent' && task.sessionId && onOpenAgent;
    const opened = !agent && open.has(rowKey(task));
    return (
      <li key={rowKey(task)} data-row={rowKey(task)} className="task" data-testid="background-task">
        <button
          className="task-row"
          aria-expanded={agent ? undefined : opened}
          title={agent ? 'Open in the sub-agent pane' : undefined}
          onClick={() => (agent ? onOpenAgent(task) : toggle(task))}
        >
          <span className="chevron" aria-hidden>
            {opened ? <ChevronDownIcon size={14} /> : <ChevronRightIcon size={14} />}
          </span>
          <span className="task-title">{task.title}</span>
          {live && task.mode && (
            <span className="task-mode" title="The mode its next step runs in">
              {modeLabel(task.mode)}
            </span>
          )}
          <span className={bad ? 'task-time failed' : 'task-time'}>{right}</span>
        </button>
        {opened && (
          <div className="task-detail">
            <TaskCommand task={task} />
            {task.kind === 'command' && <TaskOutput sessionId={sessionId} task={task} tasks={tasks} live={live} />}
            {/* A blocking agent isn't the server's to stop: its own pane has its Stop. */}
            {live && !task.blocking && <button onClick={() => stop(task)}>Stop</button>}
          </div>
        )}
      </li>
    );
  };
  return (
    // One list, so a task that ends moves to Finished as it is: what it
    // printed, and how far that is scrolled back, stay as they were.
    <ul ref={list} className="tasks" data-testid="background-pane">
      {running.length > 0 && (
        <li key="running">
          <button className="task-group" aria-expanded={groups.running} onClick={() => setGroups({ ...groups, running: !groups.running })}>
            {groups.running ? <ChevronDownIcon size={14} /> : <ChevronRightIcon size={14} />} Running {running.length}
          </button>
        </li>
      )}
      {[
        ...(groups.running ? running.map((t) => row(t, workedFor(Math.max(0, now - t.startedAt)), false, true)) : []),
        finished.length > 0 && (
          <li key="finished" data-row="finished">
            <button className="task-group" aria-expanded={groups.finished} onClick={() => setGroups({ ...groups, finished: !groups.finished })}>
              {groups.finished ? <ChevronDownIcon size={14} /> : <ChevronRightIcon size={14} />} Finished {finished.length}
            </button>
          </li>
        ),
        ...(groups.finished ? finished.slice(0, shown).map((t) => row(t, endLabel(t), failed(t), false)) : []),
      ]}
      {groups.finished && finished.length > shown && (
        <li key="more">
          <button className="task-more" onClick={() => setShown(shown + SHOWN)}>
            Show more
          </button>
        </li>
      )}
    </ul>
  );
}

/** `path` with a home folder at its start as `~`: the page isn't told which is the user's. */
export function homeShort(path: string): string {
  return path.replace(/^\/(Users|home)\/(?!Shared(\/|$))[^/]+(?=\/|$)/, '~');
}

/** A command, or an agent's prompt: its first lines, and the rest on Show all. */
function TaskCommand({ task }: { task: Task }) {
  const [all, setAll] = useState(false);
  const [cut, setCut] = useState(false);
  const code = useRef<HTMLElement>(null);
  // Whether the first lines are all of it depends on the pane's width.
  useLayoutEffect(() => {
    const el = code.current;
    if (!el || all) return;
    const measure = () => setCut(el.scrollHeight > el.clientHeight + 1);
    measure();
    const watch = new ResizeObserver(measure);
    watch.observe(el);
    return () => watch.disconnect();
  }, [all, task.detail]);
  return (
    <div>
      <p className="task-label">
        <span>
          {task.kind === 'agent' ? 'Prompt' : 'Command'}
          {task.cwd && ` · in ${homeShort(task.cwd)}`}
        </span>
        {(cut || all) && (
          <button className="link" onClick={() => setAll(!all)}>
            {all ? 'Show less' : 'Show all'}
          </button>
        )}
      </p>
      <div className="task-box">
        <code ref={code} className={all ? undefined : 'clipped'}>
          {task.detail}
        </code>
      </div>
    </div>
  );
}

/** How long after one read of a command's output the next one goes. */
const READ_AGAIN_MS = 1000;

/**
 * The end of what a command printed (`session/backgroundTerminals/read`):
 * read again each second while it runs, and twice once it has ended, a
 * second apart, for the last of it. Only the rows that are open are read,
 * and only while the pane is in view: what came meanwhile is read then.
 */
function TaskOutput({ sessionId, task, tasks, live }: { sessionId: string; task: Task; tasks: Tasks; live: boolean }) {
  const { id } = task;
  const noLonger = replaced(task, tasks);
  const [read, setRead] = useState<BackgroundTerminalsReadResponse | null>(null);
  const [failed, setFailed] = useState(false);
  const whole = useRef<HTMLDivElement>(null);
  const box = useRef<HTMLDivElement>(null);
  // Where it is scrolled to: at its end, unless scrolled back to read.
  const atEnd = useRef(true);
  const top = useRef(0);
  useEffect(() => {
    if (noLonger) return setFailed(true);
    let timer: ReturnType<typeof setTimeout> | undefined;
    let gone = false;
    const next = async (again: boolean) => {
      // Behind another pane, or in the hidden panel, it can't be seen, nor
      // scrolled: it is read once it shows.
      if (whole.current?.offsetParent == null) {
        timer = setTimeout(() => void next(again), READ_AGAIN_MS);
        return;
      }
      try {
        const answer = await call('session/backgroundTerminals/read', { sessionId, processId: id });
        if (gone) return;
        // New text would clear a selection, and once the start is left out
        // it would move what is being read: that waits.
        const selection = getSelection();
        const selecting = selection && !selection.isCollapsed && box.current?.contains(selection.anchorNode);
        const reading = live && (selecting || (answer.truncated && !atEnd.current));
        if (!reading) setRead(answer);
        setFailed(false);
      } catch {
        if (gone) return;
        setFailed(true);
      }
      if (again) timer = setTimeout(() => void next(live), READ_AGAIN_MS);
    };
    void next(true);
    return () => {
      gone = true;
      clearTimeout(timer);
    };
  }, [sessionId, id, live, noLonger]);

  // Kept there as more comes, and as its row moves in the list, which
  // scrolls it back to its start.
  useLayoutEffect(() => {
    if (box.current) box.current.scrollTop = atEnd.current ? box.current.scrollHeight : top.current;
  }, [read, tasks]);
  return (
    <div ref={whole} data-testid="task-output">
      <p className="task-label">
        <span>
          Output
          {read?.truncated && ' · the start is left out'}
          {read && failed && ' · may be incomplete'}
        </span>
        {live && <span>Live</span>}
      </p>
      {read?.output ? (
        <div
          ref={box}
          className="task-box output"
          tabIndex={0}
          role="region"
          aria-label="Output"
          onScroll={(e) => {
            const el = e.currentTarget;
            top.current = el.scrollTop;
            atEnd.current = el.scrollHeight - el.scrollTop - el.clientHeight < 8;
          }}
        >
          <code>{read.output}</code>
        </div>
      ) : (
        <p className="meta">{outputNote(read, failed, live)}</p>
      )}
    </div>
  );
}

/** What stands where there is no output to show. */
export function outputNote(read: BackgroundTerminalsReadResponse | null, failed: boolean, live: boolean): string {
  if (!read) return failed ? "Koda doesn't have its output any more." : 'Reading…';
  if (read.output == null) return 'Koda kept no output: another command left this running.';
  return live ? 'Nothing printed yet.' : 'It printed nothing.';
}

/**
 * The Activity panel's Background card: a row for each task running now,
 * with Stop, and how many finished. A row opens the task in the side panel.
 * Not drawn while there is nothing to show, as the pane isn't offered then.
 */
export function BackgroundCard({ sessionId, onTask }: { sessionId: string; onTask(task: Task | null): void }) {
  const { running, finished } = useTasks(sessionId);
  const now = useClock(running.length > 0);
  if (!running.length && !finished.length) return null;
  return (
    <section className="card" data-testid="background">
      <h2>Background</h2>
      {running.length > 0 && (
        <ul className="card-tasks">
          {running.map((task) => (
            <li key={task.id}>
              <button className="card-task" title={task.title} onClick={() => onTask(task)}>
                <span className="card-task-spinner" aria-hidden />
                <span className="card-task-text">
                  <span className="card-task-title">{task.title}</span>
                  <span className="meta">Running · {workedFor(Math.max(0, now - task.startedAt))}</span>
                </span>
                <ChevronRightIcon size={14} />
              </button>
              {/* A blocking agent isn't the server's to stop here: its pane has its Stop. */}
              {!task.blocking && (
                <button className="card-task-stop" aria-label={`Stop ${task.title}`} title="Stop" onClick={() => stopTask(sessionId, task)}>
                  <StopIcon />
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
      {finished.length > 0 && (
        <button className="card-finished" onClick={() => onTask(null)}>
          {finished.length} finished <ChevronRightIcon size={14} />
        </button>
      )}
    </section>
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
