// What to notify of the scheduled jobs' runs, which come with no window open on
// their thread, or none at all: when one needs the user, has something to
// tell, or fails. One that found nothing keeps quiet, as Codex's do.
import type { JobRun, JobRunUpdatedNotification } from '../protocol/types.gen';
import type { ServerStatus } from './server';

/** What to notify of the server's `status` while the window, whose banner says it, is closed: from there on no run is told of. */
export function serverNotice(status: Pick<ServerStatus, 'state'>): { title: string; body: string } | null {
  if (status.state === 'updated') {
    return { title: 'Restart Koda', body: 'A newer Koda is installed. Until this app restarts, it can’t tell you about your threads and scheduled jobs.' };
  }
  if (status.state !== 'unreachable') return null;
  return { title: 'Koda lost its server', body: 'Until it is back, it can’t tell you about your threads and scheduled jobs.' };
}

export class JobNotices {
  /** The threads a run goes on in: what those say is the run's to tell. */
  private readonly running = new Map<string, string>();
  /** The runs that were said to need the user. */
  private readonly needing = new Set<string>();

  /** Whether a run goes on in `thread`. */
  runsIn(thread: unknown): boolean {
    return [...this.running.values()].includes(thread as string);
  }

  /** Another connection: what became of the runs while there was none isn't known. */
  forget() {
    this.running.clear();
    this.needing.clear();
  }

  /** What `message` tells of a run, if anything. To be asked of each, also while notifications are off. */
  notice(message: { method?: string; params?: unknown }): { run: JobRun; body: string } | null {
    if (message.method !== 'job/run/updated') return null;
    const { run } = message.params as JobRunUpdatedNotification;
    const over = run.endedAt != null;
    if (over) this.running.delete(run.id);
    else if (run.threadId) this.running.set(run.id, run.threadId);
    const needed = this.needing.has(run.id);
    if (run.needsUser) this.needing.add(run.id);
    else this.needing.delete(run.id);
    const failed = run.status === 'failed' ? `Failed: ${run.reason ?? 'no reason given'}` : null;
    if (run.needsUser) {
      // Said once, also when the run ends without the answer.
      if (needed) return null;
      const left = failed ?? run.summary ?? 'It left out a command that only you can allow.';
      return { run, body: over ? left : 'It waits for your answer.' };
    }
    // An ended one that the user has just dealt with.
    if (needed && over) return null;
    if (failed) return { run, body: failed };
    if (run.status !== 'completed' || run.quiet) return null;
    return { run, body: run.summary ?? 'Finished.' };
  }
}
