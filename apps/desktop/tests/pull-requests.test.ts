// The pull requests of a session: found in what `gh pr create` printed, read
// with `gh`, and said in the Changes card.
import { describe, expect, it } from 'vitest';
import { type PullRequest, type PullRequestDeps, readPullRequest } from '../src/main/pull-requests';
import { openedPullRequests, pullRequestStatus, unsettled } from '../src/renderer/PullRequests';
import type { TurnView } from '../src/renderer/transcript';

const URL = 'https://github.com/acme/app/pull/12';

const run = (command: string, extra: object) => ({ type: 'toolCall', id: command, tool: 'Bash', arguments: { command }, ...extra });
const turn = (...items: object[]) => ({ id: 't', status: 'completed', items }) as unknown as TurnView;

describe('openedPullRequests', () => {
  it('takes the address gh pr create prints, the newest first, each once', () => {
    const other = URL.replace('12', '13');
    expect(
      openedPullRequests([
        turn(run('git push && gh pr create --fill', { output: `Exit code: 0\n\n--- stdout (1 lines) ---\n${URL}` })),
        // Still running, and waiting for the checks in the same command.
        turn(run('gh pr create --fill; gh pr checks --watch', { liveOutput: `${URL}\n${other}\n` })),
      ]),
    ).toEqual([other, URL]);
  });

  it('takes one a background command printed', () => {
    expect(openedPullRequests([], ['ok. 12 passed', `created\n${URL}\n`])).toEqual([URL]);
  });

  it('leaves out other commands, other addresses and an address in a sentence', () => {
    expect(
      openedPullRequests([
        turn(
          run('gh pr list', { output: URL }),
          run('gh pr create -w', { output: `See ${URL}\nhttps://example.com/acme/app/pull/1\n${URL}/files` }),
        ),
      ]),
    ).toEqual([]);
  });
});

describe('unsettled', () => {
  it('reads again while checks run, and for a while when there are none', () => {
    const open = (total: number, running: number): PullRequest => ({ title: '', state: 'open', draft: false, checks: { total, running, failed: 0 } });
    expect(unsettled(open(3, 1), 500)).toBe(true);
    expect(unsettled(open(3, 0), 1)).toBe(false);
    expect(unsettled(open(0, 0), 1)).toBe(true);
    expect(unsettled(open(0, 0), 10)).toBe(false);
    expect(unsettled({ ...open(3, 1), state: 'closed' }, 1)).toBe(false);
    expect(unsettled({ problem: 'failed' }, 1)).toBe(true);
    expect(unsettled({ problem: 'failed' }, 10)).toBe(false);
    expect(unsettled({ problem: 'missing' }, 1)).toBe(false);
  });
});

describe('readPullRequest', () => {
  type Result = Partial<Awaited<ReturnType<PullRequestDeps['gh']>>>;
  /** A `gh` whose `pr view` gives `view`, and whose `pr checks` gives `checks`. */
  const answering = (view: Result, checks: Result = {}): PullRequestDeps => ({
    gh: async (args) => ({ stdout: '', stderr: '', code: 0, ...(args[1] === 'checks' ? checks : view) }),
  });
  const viewed = (state: string) => ({ stdout: JSON.stringify({ title: 'A change', state, isDraft: true }) });

  it('asks only about a pull request on github.com', async () => {
    for (const sent of ['https://evil.example/acme/app/pull/12', `${URL} --web`, '--web', 12, null]) {
      await expect(readPullRequest(answering({}), sent)).rejects.toThrow('refused');
    }
  });

  it('reads its state and checks', async () => {
    const stdout = JSON.stringify(['pass', 'fail', 'cancel', 'skipping', 'pending'].map((bucket) => ({ bucket })));
    const read = { title: 'A change', state: 'open', draft: true };
    expect(await readPullRequest(answering(viewed('OPEN'), { stdout }), URL)).toEqual({
      ...read,
      checks: { total: 4, running: 1, failed: 2 },
    });
    // None reported, which `gh` calls an error.
    const checks = { total: 0, running: 0, failed: 0 };
    const none = { code: 1, stderr: "no checks reported on the 'x' branch" };
    expect(await readPullRequest(answering(viewed('OPEN'), none), URL)).toEqual({ ...read, checks });
    // Of one that is merged they aren't asked for.
    expect(await readPullRequest(answering(viewed('MERGED'), { code: 1 }), URL)).toEqual({ ...read, state: 'merged', checks });
    expect(await readPullRequest(answering(viewed('OPEN'), { code: 1, stderr: 'timeout' }), URL)).toEqual({ problem: 'failed' });
  });

  it('says why it could not', async () => {
    for (const [result, problem] of [
      [{ code: 'ENOENT' }, 'missing'],
      [{ code: 4 }, 'signedOut'],
      [{ code: 1, stderr: 'To re-authenticate, run: gh auth login -h github.com' }, 'signedOut'],
      [{ code: 1, stderr: 'error connecting to api.github.com' }, 'failed'],
      [{ code: null }, 'failed'],
      [{ stdout: 'not JSON' }, 'failed'],
    ] as const) {
      expect(await readPullRequest(answering(result), URL), JSON.stringify(result)).toEqual({ problem });
    }
  });
});

describe('pullRequestStatus', () => {
  it('says what its checks do, then how it ended', () => {
    const pr = (extra: Partial<PullRequest>, checks: Partial<PullRequest['checks']> = {}): PullRequest => ({
      title: 'A change',
      state: 'open',
      draft: false,
      checks: { total: 14, running: 0, failed: 0, ...checks },
      ...extra,
    });
    for (const [answer, mark, text] of [
      [undefined, null, 'Reading its checks…'],
      [pr({}, { running: 3 }), 'running', '3 of 14 checks running'],
      [pr({}, { running: 3, failed: 2 }), 'failed', '2 of 14 checks failed'],
      [pr({}), 'passed', '14 checks passed'],
      [pr({}, { total: 1 }), 'passed', '1 check passed'],
      [pr({}, { total: 0 }), null, 'No checks'],
      [pr({ state: 'merged' }, { failed: 1 }), 'passed', 'Merged'],
      [pr({ state: 'closed' }), null, 'Closed'],
      [{ problem: 'signedOut' }, null, 'Sign in to gh to see its checks'],
    ] as const) {
      expect(pullRequestStatus(answer), text).toEqual({ mark, text });
    }
  });
});
