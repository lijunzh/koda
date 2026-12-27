// The scheduled jobs as the server has them: listed once somebody shows one
// and each time the connection comes back, then kept by its notices.
import { useEffect, useState, useSyncExternalStore } from 'react';
import type { Job, JobDeletedNotification, JobUpdatedNotification } from '../protocol/types.gen';
import { call, type RpcMessage } from './bridge';
import { modelName } from './models';
import { useReconnects } from './reconnects';

/** The jobs by id; null until they were listed. */
export type Jobs = ReadonlyMap<string, Job> | null;

/** `jobs` after the server's messages. */
export function withJobs(jobs: Jobs, batch: readonly RpcMessage[]): Jobs {
  if (!jobs) return jobs;
  let next: Map<string, Job> | null = null;
  for (const message of batch) {
    if (message.method === 'job/updated') {
      const { job } = message.params as JobUpdatedNotification;
      next ??= new Map(jobs);
      next.set(job.id, job);
    } else if (message.method === 'job/deleted') {
      next ??= new Map(jobs);
      next.delete((message.params as JobDeletedNotification).jobId);
    }
  }
  return next ?? jobs;
}

let jobs: Jobs = null;
const watchers = new Set<() => void>();
let stop: (() => void) | null = null;

function set(next: Jobs) {
  if (next === jobs) return;
  jobs = next;
  for (const watcher of watchers) watcher();
}

/** List them; what comes while the answer is on its way is added to it. */
function list() {
  let missed: RpcMessage[] = [];
  const stopHearing = window.koda.onMessages((batch) => void missed.push(...batch));
  call('job/list', {}).then(
    (answer) => {
      stopHearing();
      set(withJobs(new Map(answer.data.map((job) => [job.id, job])), missed));
      missed = [];
    },
    // An older server, or none: nothing to show.
    () => stopHearing(),
  );
}

function watch(watcher: () => void): () => void {
  watchers.add(watcher);
  stop ??= window.koda.onMessages((batch) => set(withJobs(jobs, batch)));
  return () => {
    watchers.delete(watcher);
    if (watchers.size) return;
    // Nobody looks: what is known goes stale from here.
    stop?.();
    stop = null;
    jobs = null;
  };
}

/** The jobs, kept current while something shows them. */
export function useJobs(): Jobs {
  const reconnects = useReconnects();
  const now = useSyncExternalStore(watch, () => jobs);
  useEffect(() => {
    if (jobs === null || reconnects > 0) list();
  }, [reconnects]);
  return now;
}

const DAY = 24 * 60 * 60 * 1000;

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
