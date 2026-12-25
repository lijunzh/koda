// A pull request's state and checks, for the Changes card: read with the
// GitHub CLI (`gh`), signed in as the user, as Claude Code's desktop app reads
// them. The page names a pull request by its address, and only one on
// github.com is asked about: `gh` sends its sign-in to the host it asks.

export interface PullRequest {
  title: string;
  state: 'open' | 'merged' | 'closed';
  draft: boolean;
  /** While it is open, its checks but those skipped: how many there are, still run, and failed or were cancelled. */
  checks: { total: number; running: number; failed: number };
}

/** The pull request, or why it couldn't be read: no `gh`, `gh` isn't signed in, or anything else. */
export type PullRequestAnswer = PullRequest | { problem: 'missing' | 'signedOut' | 'failed' };

export interface PullRequestDeps {
  /** Run `gh` with `args`: what it printed, and how it failed if it did. */
  gh(args: string[]): Promise<{ stdout: string; stderr: string; code: number | string | null }>;
}

const ADDRESS = /^https:\/\/github\.com\/[\w.-]+\/[\w.-]+\/pull\/\d+$/;

export async function readPullRequest(deps: PullRequestDeps, sent: unknown): Promise<PullRequestAnswer> {
  if (typeof sent !== 'string' || !ADDRESS.test(sent)) throw new Error('refused: not a pull request on github.com');
  const { stdout, stderr, code } = await deps.gh(['pr', 'view', sent, '--json', 'title,state,isDraft']);
  if (code === 'ENOENT') return { problem: 'missing' };
  // `gh` exits with 4 when it needs a sign-in, and names the command for it when one has expired.
  if (code === 4 || (code !== 0 && stderr.includes('gh auth login'))) return { problem: 'signedOut' };
  if (code !== 0) return { problem: 'failed' };
  try {
    const read = JSON.parse(stdout) as { title: string; state: string; isDraft: boolean };
    const state = read.state === 'MERGED' ? 'merged' : read.state === 'CLOSED' ? 'closed' : 'open';
    const checks = state === 'open' ? await readChecks(deps, sent) : NO_CHECKS;
    return checks ? { title: read.title, state, draft: read.isDraft, checks } : { problem: 'failed' };
  } catch {
    return { problem: 'failed' };
  }
}

const NO_CHECKS = { total: 0, running: 0, failed: 0 };

/** The checks as `gh pr checks` sorts them, the latest run of each; null when they couldn't be read. */
async function readChecks(deps: PullRequestDeps, url: string): Promise<PullRequest['checks'] | null> {
  const { stdout, stderr, code } = await deps.gh(['pr', 'checks', url, '--json', 'bucket']);
  // An error to `gh`: none has been reported, for now or for good.
  if (code !== 0 && stderr.includes('no checks reported')) return NO_CHECKS;
  if (code !== 0) return null;
  const buckets = (JSON.parse(stdout) as Array<{ bucket: string }>).map((check) => check.bucket).filter((b) => b !== 'skipping');
  const count = (...which: string[]) => buckets.filter((b) => which.includes(b)).length;
  return { total: buckets.length, running: count('pending'), failed: count('fail', 'cancel') };
}
