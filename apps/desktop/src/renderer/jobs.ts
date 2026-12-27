// The scheduled jobs and their latest runs as the server has them: listed once
// somebody shows them and each time the connection comes back, then kept by its
// notices.
import { createContext, useContext, useEffect, useState, useSyncExternalStore } from 'react';
import type { Job, JobDeletedNotification, JobRun, JobRunUpdatedNotification, JobUpdatedNotification } from '../protocol/types.gen';
import { call, type RpcMessage } from './bridge';
import { modelName } from './models';
import { useReconnects } from './reconnects';
import { seenStore } from './seen';

export interface JobsState {
  /** The jobs by id. */
  jobs: ReadonlyMap<string, Job>;
  /** Each job's runs, the latest first. */
  runs: ReadonlyMap<string, readonly JobRun[]>;
}

/** The jobs by id; null until they were listed. */
export type Jobs = JobsState['jobs'] | null;

/** How many runs of a job are asked for, and kept. */
const RUNS = 20;

const latestFirst = (a: JobRun, b: JobRun) => b.dueAt - a.dueAt;

/** `runs` with `more` of the same job, each as said last. */
export function withRuns(runs: readonly JobRun[], more: readonly JobRun[]): JobRun[] {
  const byId = new Map([...runs, ...more].map((run) => [run.id, run]));
  return [...byId.values()].sort(latestFirst);
}

/** `state` after the server's messages. */
export function withJobs(state: JobsState | null, batch: readonly RpcMessage[]): JobsState | null {
  if (!state) return state;
  let jobs: Map<string, Job> | null = null;
  let runs: Map<string, readonly JobRun[]> | null = null;
  for (const message of batch) {
    if (message.method === 'job/updated') {
      const { job } = message.params as JobUpdatedNotification;
      jobs ??= new Map(state.jobs);
      jobs.set(job.id, job);
    } else if (message.method === 'job/deleted') {
      const { jobId } = message.params as JobDeletedNotification;
      jobs ??= new Map(state.jobs);
      jobs.delete(jobId);
      runs ??= new Map(state.runs);
      runs.delete(jobId);
    } else if (message.method === 'job/run/updated') {
      const { run } = message.params as JobRunUpdatedNotification;
      runs ??= new Map(state.runs);
      runs.set(run.jobId, withRuns(runs.get(run.jobId) ?? [], [run]));
    }
  }
  return jobs || runs ? { jobs: jobs ?? state.jobs, runs: runs ?? state.runs } : state;
}

let state: JobsState | null = null;
const watchers = new Set<() => void>();
let stop: (() => void) | null = null;

function set(next: JobsState | null) {
  if (next === state) return;
  state = next;
  for (const watcher of watchers) watcher();
}

/** The connection they are being listed on, for all that show them at once, and the one they were listed on last. */
let listing: number | null = null;
let listedOn: number | null = null;

/** What `ask` answers, and the server's messages since it was asked, which are newer. */
async function heardWith<T>(ask: () => Promise<T>): Promise<[T, RpcMessage[]]> {
  const missed: RpcMessage[] = [];
  const stopHearing = window.koda.onMessages((batch) => void missed.push(...batch));
  try {
    return [await ask(), missed];
  } finally {
    stopHearing();
  }
}

/** List them on connection `on`: the jobs, their latest runs, and those that need the user however many came after. */
async function list(on: number) {
  if (listing === on) return;
  listing = on;
  try {
    const [listed, missed] = await heardWith(async () => {
      const { data, runs: shown } = await call('job/list', {});
      const latest = await Promise.all(
        data.map((job) => call('job/runs/list', { jobId: job.id, limit: RUNS }).then((answer) => answer.data, () => [])),
      );
      return data.map((job, i) => ({ job, runs: [...(shown ?? []).filter((run) => run.jobId === job.id), ...latest[i]] }));
    });
    // Nobody may look any more, or the connection be another: then it is old.
    if (listing !== on || !watchers.size) return;
    // More of a job's runs may be known from its page.
    const runs = new Map(listed.map(({ job, runs }) => [job.id, withRuns(state?.runs.get(job.id) ?? [], runs)]));
    listedOn = on;
    set(withJobs({ jobs: new Map(listed.map(({ job }) => [job.id, job])), runs }, missed));
  } catch {
    // The connection went: they are listed again with the next one.
  } finally {
    if (listing === on) listing = null;
  }
}

/** Ask for up to `limit` of job `id`'s runs, for a page that shows more of them. */
export async function moreRuns(id: string, limit: number): Promise<void> {
  const [{ data }, missed] = await heardWith(() => call('job/runs/list', { jobId: id, limit }));
  if (!state?.jobs.has(id)) return;
  set(withJobs({ ...state, runs: new Map(state.runs).set(id, withRuns(state.runs.get(id) ?? [], data)) }, missed));
}

function watch(watcher: () => void): () => void {
  watchers.add(watcher);
  stop ??= window.koda.onMessages((batch) => set(withJobs(state, batch)));
  return () => {
    watchers.delete(watcher);
    if (watchers.size) return;
    // Nobody looks: what is known goes stale from here.
    stop?.();
    stop = null;
    state = null;
    listedOn = null;
  };
}

/** The jobs and their runs, kept current while something shows them; null until they were listed. */
export function useJobsState(): JobsState | null {
  const reconnects = useReconnects();
  const now = useSyncExternalStore(watch, () => state);
  useEffect(() => {
    if (state === null || listedOn !== reconnects) void list(reconnects);
  }, [reconnects]);
  return now;
}

export const useJobs = (): Jobs => useJobsState()?.jobs ?? null;

/** Opens a job's page in the window's focused pane. */
export const OpenJob = createContext<(id: string) => void>(() => {});
export const useOpenJob = () => useContext(OpenJob);

// ── What the user has seen of the runs ───────────────────────────────────

const SEEN_KEY = 'koda.jobsSeen';

function seenJobs(): Record<string, number> {
  try {
    return (JSON.parse(window.localStorage.getItem(SEEN_KEY) ?? '{}') ?? {}) as Record<string, number>;
  } catch {
    return {};
  }
}

/** The user has looked at job `id`'s runs until now: called as its page is left, so that what is new shows while it is open. */
export function sawJob(id: string, jobs: Jobs, now = Date.now() / 1000) {
  // Without the ones that are gone.
  const kept = Object.entries(seenJobs()).filter(([key]) => !jobs || jobs.has(key));
  try {
    window.localStorage.setItem(SEEN_KEY, JSON.stringify({ ...Object.fromEntries(kept), [id]: now }));
  } catch {
    // Storage is full or unavailable: the dots come back with the next start.
  }
}

/** Whether `run` has a result that wasn't looked at, on its job's page or in its thread. */
export function isNew(run: JobRun, jobSeenAt: number, threadSeenAt: number): boolean {
  if (run.quiet || run.endedAt == null || (run.status !== 'completed' && run.status !== 'failed')) return false;
  return run.endedAt > Math.max(jobSeenAt, threadSeenAt);
}

/** `runs`' new ones, by id. A job that comes back to a thread has none: that thread has the dot. */
export function newRuns(job: Job, runs: readonly JobRun[]): ReadonlySet<string> {
  if (job.threadId) return new Set();
  const at = seenJobs()[job.id] ?? 0;
  return new Set(runs.filter((run) => isNew(run, at, run.threadId ? seenStore().seenAt(run.threadId) : 0)).map((run) => run.id));
}

const DAY = 24 * 60 * 60 * 1000;

/** Why a call to the main process failed, without Electron's words before it. */
export const reason = (e: unknown) => String((e as Error)?.message ?? e).replace(/^(Error invoking remote method '[^']+': )?(Error: )?/, '');

/** What the user said, without the marks around what they pasted in the terminal (`koda-protocol/src/pasted.rs`). */
export function withoutPasteMarks(text: string): string {
  return text.replace(/<reference type="pasted" chars="\d+">\n([\s\S]*?)\n<\/reference>/g, '$1');
}

/** Whether nothing about a job changed but when it runs next and was written last, as the server decides whether it can be put back. */
export function sameJob(one: Job, other: Job): boolean {
  const bare = (job: Job) =>
    JSON.stringify(
      Object.entries({ ...job, nextRunAt: null, updatedAt: 0, scheduleText: '' })
        .filter(([, value]) => value != null)
        .sort(([a], [b]) => (a < b ? -1 : 1)),
    );
  return bare(one) === bare(other);
}

/** When a job runs next: the time alone today, the weekday in the days ahead, else the date. */
export function nextRunText(at: number, now: Date = new Date()): string {
  const then = new Date(at * 1000);
  const time = then.toLocaleTimeString('en-US', { hour: 'numeric', minute: '2-digit' });
  const midnight = (day: Date) => new Date(day.getFullYear(), day.getMonth(), day.getDate()).getTime();
  // Rounded: a day the clocks change has 23 or 25 hours.
  const days = Math.round((midnight(then) - midnight(now)) / DAY);
  if (days === 0) return time;
  if (days > 0 && days < 7) return `${then.toLocaleDateString('en-US', { weekday: 'long' })}, ${time}`;
  const year = then.getFullYear() === now.getFullYear() ? undefined : 'numeric';
  return `${then.toLocaleDateString('en-US', { month: 'long', day: 'numeric', year })}, ${time}`;
}

/** The same in a sentence, for the job's page: "tomorrow at 8:30 AM". */
export function nextRunSentence(at: number, now: Date = new Date()): string {
  const [day, time] = splitTime(nextRunText(at, now));
  const tomorrow = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1).toLocaleDateString('en-US', { weekday: 'long' });
  return `${day === null ? 'today' : day === tomorrow ? 'tomorrow' : day} at ${time}`;
}

/** "Monday, 9:00 AM" as its day and time; the time alone has no day. */
function splitTime(text: string): [string | null, string] {
  const comma = text.lastIndexOf(', ');
  return comma < 0 ? [null, text] : [text.slice(0, comma), text.slice(comma + 2)];
}

/** When something was, or is, with its day: "Today, 8:30 AM", the weekday in the last days, else the date. */
export function whenText(at: number, now: Date = new Date()): string {
  const then = new Date(at * 1000);
  const time = then.toLocaleTimeString('en-US', { hour: 'numeric', minute: '2-digit' });
  const midnight = (day: Date) => new Date(day.getFullYear(), day.getMonth(), day.getDate()).getTime();
  const days = Math.round((midnight(now) - midnight(then)) / DAY);
  if (days === 0) return `Today, ${time}`;
  if (days === 1) return `Yesterday, ${time}`;
  if (days > 0 && days < 7) return `${then.toLocaleDateString('en-US', { weekday: 'long' })}, ${time}`;
  const year = then.getFullYear() === now.getFullYear() ? undefined : 'numeric';
  return `${then.toLocaleDateString('en-US', { month: 'long', day: 'numeric', year })}, ${time}`;
}

/** How late a run may start and still be on time, in seconds: the server looks at the clock every 15. */
const LATE = 5 * 60;

/** How long what a run left can still be answered, in seconds, as on the server: the app may have heard of it days ago. */
const NEEDS_FOR = 24 * 60 * 60;

/** Whether `run` still needs the user. */
export const needsUser = (run: JobRun, now: Date = new Date()) => run.needsUser && (run.endedAt == null || now.getTime() / 1000 - run.endedAt < NEEDS_FOR);

export interface RunText {
  title: string;
  tone: 'waiting' | 'failed' | 'quiet' | null;
  /** When it was, and what there is to say of it. */
  detail: string;
}

/** What a run's row says. */
export function runText(run: JobRun, now?: Date): RunText {
  const when = whenText(run.startedAt ?? run.dueAt, now);
  const started = run.startedAt ?? run.dueAt;
  const sameDay = new Date(started * 1000).toDateString() === new Date(run.dueAt * 1000).toDateString();
  const due = whenText(run.dueAt, now);
  const late = started - run.dueAt > LATE ? `Ran late, was due ${sameDay ? due.slice(due.lastIndexOf(', ') + 2) : due}` : null;
  const line = (...more: (string | null | undefined)[]) => [when, ...more].filter(Boolean).join(' · ');
  if (needsUser(run, now)) {
    return { title: 'Waiting for you', tone: 'waiting', detail: line(run.endedAt == null ? 'It has a question' : run.summary, late) };
  }
  switch (run.status) {
    case 'running':
      return { title: 'Running', tone: null, detail: line(late) };
    case 'skipped':
      return { title: 'Skipped', tone: 'quiet', detail: line(run.reason) };
    case 'failed':
      return { title: 'Failed', tone: 'failed', detail: line(run.reason) };
    case 'stopped':
      return { title: 'Stopped', tone: 'quiet', detail: line(run.reason) };
    default:
      if (run.quiet) return { title: 'Nothing needed you', tone: null, detail: line(late ?? run.summary) };
      return { title: run.summary ?? 'Finished', tone: null, detail: line(late) };
  }
}

/** "9 runs this month, 410k tokens"; `more`, if there are runs of the month that weren't listed. */
export function monthText(runs: readonly JobRun[], limit: number, now: Date = new Date()): string {
  const start = new Date(now.getFullYear(), now.getMonth(), 1).getTime() / 1000;
  const ran = runs.filter((run) => run.startedAt != null && run.startedAt >= start);
  const over = runs.length >= limit && runs.every((run) => run.dueAt >= start);
  const tokens = ran.reduce((sum, run) => sum + run.tokens, 0);
  const count = `${over ? 'Over ' : ''}${ran.length} ${ran.length === 1 ? 'run' : 'runs'} this month`;
  return `${count}, ${over ? 'over ' : ''}${tokensText(tokens)} tokens`;
}

export function tokensText(tokens: number): string {
  if (tokens < 1000) return String(tokens);
  if (tokens < 999_500) return `${Math.round(tokens / 1000)}k`;
  return `${(tokens / 1_000_000).toFixed(1)}M`;
}

/** The schedule in words, with what the job goes on until. */
export function scheduleText(job: Pick<Job, 'scheduleText' | 'until'>): string {
  return job.until ? `${job.scheduleText}, until ${job.until}` : job.scheduleText;
}

const names = new Map<string, Promise<ReadonlyMap<string, string>>>();

/** What the model menu calls a job's model; its alias or id until that is known. */
export function useModelName(provider: string, model: string): string {
  const [name, setName] = useState(model);
  useEffect(() => {
    let live = true;
    const known =
      names.get(provider) ??
      call('model/list', { modelProvider: provider }).then(
        (answer) =>
          new Map(
            (answer.data ?? []).flatMap((m) => [m.id, m.alias].flatMap((key) => (key ? [[key, modelName(m)] as const] : []))),
          ),
        // Asked again next time.
        () => {
          names.delete(provider);
          return new Map<string, string>();
        },
      );
    names.set(provider, known);
    void known.then((list) => live && setName(list.get(model) ?? model));
    return () => {
      live = false;
    };
  }, [provider, model]);
  return name;
}
