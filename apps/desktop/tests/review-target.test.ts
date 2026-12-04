// `/review [target]` from the app reads its words as the TUI does
// (`resolve_target`): a branch, a commit, else instructions (`main/review.ts`).
import { describe, expect, it } from 'vitest';
import { resolveTarget, startReview } from '../src/main/review';

const git = (known: Record<string, string>) => async (_cwd: string, args: string[]) => known[args.join(' ')] ?? null;

describe('/review', () => {
  it('reviews the changes alone, then a branch, a commit, or instructions', async () => {
    const repo = git({
      'rev-parse --verify --quiet refs/heads/main': 'aaa',
      'rev-parse --verify --quiet refs/remotes/origin/main': 'bbb',
      'rev-parse --verify --quiet HEAD^{commit}': 'c'.repeat(40),
      [`log -1 --format=%s ${'c'.repeat(40)}`]: 'Fix the parser',
    });
    expect(await resolveTarget(repo, '/r', '  ')).toEqual({ type: 'uncommittedChanges' });
    expect(await resolveTarget(repo, '/r', 'main')).toEqual({ type: 'baseBranch', branch: 'main' });
    expect(await resolveTarget(repo, '/r', 'origin/main')).toEqual({ type: 'baseBranch', branch: 'origin/main' });
    expect(await resolveTarget(repo, '/r', 'HEAD')).toEqual({ type: 'commit', sha: 'c'.repeat(40), title: 'Fix the parser' });
    expect(await resolveTarget(repo, '/r', 'look at error handling')).toEqual({ type: 'custom', instructions: 'look at error handling' });
    expect(await resolveTarget(repo, '/r', 'nothere')).toEqual({ type: 'custom', instructions: 'nothere' });
  });

  it("never hands git a word that reads as an option", async () => {
    const asked: string[][] = [];
    const spy = async (_cwd: string, args: string[]) => (asked.push(args), 'x');
    expect(await resolveTarget(spy, '/r', '--output=/tmp/x')).toEqual({ type: 'custom', instructions: '--output=/tmp/x' });
    expect(asked).toEqual([]);
  });

  it("starts the review in the session's own folder, inline", async () => {
    const sent: Array<[string, unknown]> = [];
    const deps = {
      request: async (method: string, params: unknown) => {
        if (method === 'session/read') return { session: { cwd: '/repo' } };
        sent.push([method, params]);
        return {};
      },
      isFolder: async () => true,
      reveal: () => {},
      openTerminal: async () => {},
      git: async (cwd: string, args: string[]) => (cwd === '/repo' && args.at(-1) === 'refs/heads/main' ? 'aaa' : null),
    };
    await startReview(deps, 's1', 'main');
    expect(sent).toEqual([['review/start', { sessionId: 's1', target: { type: 'baseBranch', branch: 'main' } }]]);
    await expect(startReview(deps, '', 'x')).rejects.toThrow(/refused/);
    await expect(startReview(deps, 's1', 3)).rejects.toThrow(/refused/);
  });
});
