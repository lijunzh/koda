// Who answers when a command asks to leave the sandbox (`approvals_reviewer`
// in Koda's config.toml), which the Mode menu turns on and off: a second model,
// unless the file says `user`. The main process reads and writes it, as the
// page can't touch Koda's config; open sessions go by it at once. Turning it on
// waits for a yes in a dialog of the system's, as switching to Auto does: from
// then on commands leave the sandbox that a person used to be asked about.
import type { NetworkHostsDeps } from './network-hosts';

export interface AutoReviewDeps extends NetworkHostsDeps {
  confirmOn(): Promise<boolean>;
}

/** Whether a second model answers. */
export async function readAutoReview(deps: NetworkHostsDeps): Promise<boolean> {
  const answer = (await deps.request('config/read', {})) as { config?: { approvals_reviewer?: unknown } } | null;
  return answer?.config?.approvals_reviewer !== 'user';
}

/** Turn it on or off; resolves with the setting now. */
export async function setAutoReview(deps: AutoReviewDeps, sent: unknown): Promise<boolean> {
  if (typeof sent !== 'boolean') throw new Error('refused: on or off');
  if (sent && !(await deps.confirmOn())) return readAutoReview(deps);
  await deps.request('config/batchWrite', {
    edits: [{ keyPath: 'approvals_reviewer', value: sent ? 'auto_review' : 'user', mergeStrategy: 'replace' }],
  });
  return sent;
}
