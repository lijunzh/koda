// `/review [target]` from the app, as the TUI's `/review`: alone it reviews
// the working tree's changes; with a word, a branch first (a branch is a
// commit too), then a commit, else the words are the reviewer's
// instructions (`resolve_target` in koda-tui). The words are read here, with
// git in the session's own folder, which the main process looks up: the page
// names only the session.
import { folderFor, type FolderDeps } from './folders';

/** Codex's `ReviewTarget`, as `review/start` takes it. */
export type ReviewTarget =
  | { type: 'uncommittedChanges' }
  | { type: 'baseBranch'; branch: string }
  | { type: 'commit'; sha: string; title?: string }
  | { type: 'custom'; instructions: string };

/** Git's one line of output for `args` in `cwd`, or null when it fails or says nothing. */
export type GitLine = (cwd: string, args: string[]) => Promise<string | null>;

/** What `/review <arg>` names in the repository at `cwd`, as the TUI resolves it. */
export async function resolveTarget(git: GitLine, cwd: string, arg: string): Promise<ReviewTarget> {
  const words = arg.trim();
  if (!words) return { type: 'uncommittedChanges' };
  const oneWord = !/\s/.test(words);
  // `--` can't make a word an option to git.
  if (oneWord && !words.startsWith('-')) {
    for (const prefix of ['refs/heads/', 'refs/remotes/']) {
      if (await git(cwd, ['rev-parse', '--verify', '--quiet', `${prefix}${words}`])) return { type: 'baseBranch', branch: words };
    }
    const sha = await git(cwd, ['rev-parse', '--verify', '--quiet', `${words}^{commit}`]);
    if (sha) {
      const title = await git(cwd, ['log', '-1', '--format=%s', sha]);
      return title ? { type: 'commit', sha, title } : { type: 'commit', sha };
    }
  }
  return { type: 'custom', instructions: words };
}

export interface ReviewDeps extends FolderDeps {
  git: GitLine;
}

/** Start a review of what `arg` names in session `sessionId`, inline, as `/review` does. */
export async function startReview(deps: ReviewDeps, sessionId: unknown, arg: unknown): Promise<void> {
  if (typeof sessionId !== 'string' || !sessionId) throw new Error('refused: a session id');
  if (typeof arg !== 'string' || arg.length > 10_000) throw new Error('refused: what to review');
  const cwd = await folderFor(deps, { sessionId, folder: 'project' });
  const target = await resolveTarget(deps.git, cwd, arg);
  await deps.request('review/start', { sessionId, target });
}
