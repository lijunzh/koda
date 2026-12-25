// The pull requests a session opened, at the top of the Activity panel's
// Changes card with their checks, where Claude Code's desktop app has them.
// They are found in the conversation: `gh pr create` prints the new pull
// request's address on a line of its own, and what a command prints is there
// as it comes, so the row shows while the same command still waits for CI.
// One that ran in the background printed it there instead.
import { useEffect, useState } from 'react';
import type { PullRequestAnswer } from '../main/pull-requests';
import { replaced, rowKey, type Task, useTasks } from './BackgroundTasks';
import { call } from './bridge';
import { CheckIcon, CrossIcon, OpenOutIcon, PullRequestIcon } from './Icons';
import { runningTurn, type TranscriptState, type TurnView } from './transcript';

const CREATES = /\bgh\s+pr\s+create\b/;
const ADDRESS = /^https:\/\/github\.com\/[\w.-]+\/[\w.-]+\/pull\/\d+$/;

/** The addresses that stand on a line of their own in what `gh pr create` printed. */
function addresses(printed: string): string[] {
  return printed
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => ADDRESS.test(line));
}

/**
 * The addresses of the pull requests a session opened, the newest first: in
 * `turns`, and in `background`, what its background commands printed.
 */
export function openedPullRequests(turns: readonly TurnView[], background: Iterable<string> = []): string[] {
  const found = new Set<string>();
  for (const turn of turns) {
    for (const item of turn.items) {
      if (item.type !== 'toolCall' || item.tool !== 'Bash') continue;
      const command = (item.arguments as { command?: unknown } | null)?.command;
      if (typeof command !== 'string' || !CREATES.test(command)) continue;
      for (const address of addresses(item.output ?? item.liveOutput ?? '')) found.add(address);
    }
  }
  for (const printed of background) for (const address of addresses(printed)) found.add(address);
  return [...found].reverse();
}

export interface PullRequestStatus {
  mark: 'running' | 'passed' | 'failed' | null;
  text: string;
}

/** What a pull request's row says beside its number. */
export function pullRequestStatus(answer: PullRequestAnswer | undefined): PullRequestStatus {
  if (!answer) return { mark: null, text: 'Reading its checks…' };
  if ('problem' in answer) {
    const why = {
      missing: 'Install gh to see its checks',
      signedOut: 'Sign in to gh to see its checks',
      failed: "Couldn't read its checks",
    };
    return { mark: null, text: why[answer.problem] };
  }
  if (answer.state === 'merged') return { mark: 'passed', text: 'Merged' };
  if (answer.state === 'closed') return { mark: null, text: 'Closed' };
  const { total, running, failed } = answer.checks;
  const checks = total === 1 ? 'check' : 'checks';
  if (failed) return { mark: 'failed', text: `${failed} of ${total} ${checks} failed` };
  if (running) return { mark: 'running', text: `${running} of ${total} ${checks} running` };
  return total ? { mark: 'passed', text: `${total} ${checks} passed` } : { mark: null, text: 'No checks' };
}

/** How long after one read of unsettled checks the next one goes. */
const READ_AGAIN_MS = 30_000;
/** How many reads in a row may find no checks, or fail, before the next waits for a turn's end or the window. */
const EMPTY_READS = 10;

/** Whether it may still change by itself: checks run, or the last `empty` reads found none or failed, and more may not. */
export function unsettled(answer: PullRequestAnswer | undefined, empty: number): boolean {
  if (!answer) return true;
  if ('problem' in answer) return answer.problem === 'failed' && empty < EMPTY_READS;
  if (answer.state !== 'open') return false;
  return answer.checks.running > 0 || (answer.checks.total === 0 && empty < EMPTY_READS);
}

/** The latest answers, kept while the app runs: the panel can be closed and opened again. */
const answers = new Map<string, PullRequestAnswer>();
/** How many reads in a row found no checks, or failed. */
const empty = new Map<string, number>();

const merged = (url: string) => {
  const answer = answers.get(url);
  return answer && !('problem' in answer) && answer.state === 'merged';
};

/**
 * Each of `urls` as GitHub last had it: read as it appears, and until it is
 * merged, when a turn ends, when the window comes back to the front, and every
 * half minute while its checks run and the window shows.
 */
function usePullRequests(urls: readonly string[], turnRunning: boolean): ReadonlyMap<string, PullRequestAnswer> {
  const [, drawn] = useState(0);
  const list = urls.join('\n');
  useEffect(() => {
    if (!list) return;
    let gone = false;
    const read = (url: string) =>
      window.koda.pullRequest(url).then(
        (answer) => {
          const nothing = 'problem' in answer || !answer.checks.total;
          empty.set(url, nothing ? (empty.get(url) ?? 0) + 1 : 0);
          // What was known stands while GitHub can't be reached.
          if ('problem' in answer && answer.problem === 'failed' && answers.has(url)) return;
          answers.set(url, answer);
          if (!gone) drawn((n) => n + 1);
        },
        () => {},
      );
    const all = () => list.split('\n').forEach((url) => merged(url) || void read(url));
    // A turn that starts has changed nothing yet.
    if (!turnRunning || list.split('\n').some((url) => !answers.has(url))) all();
    const timer = setInterval(() => {
      if (document.visibilityState !== 'visible') return;
      for (const url of list.split('\n')) if (unsettled(answers.get(url), empty.get(url) ?? 0)) void read(url);
    }, READ_AGAIN_MS);
    window.addEventListener('focus', all);
    return () => {
      gone = true;
      clearInterval(timer);
      window.removeEventListener('focus', all);
    };
  }, [list, turnRunning]);
  return answers;
}

/** What each session's background commands that open a pull request printed, by task, kept while the app runs. */
const printedBySession = new Map<string, Map<string, string>>();

/** Read as such a command starts and finishes, and every half minute between, until its address has come. */
function usePrintedInBackground(sessionId: string): Iterable<string> {
  const [, drawn] = useState(0);
  const { running, finished } = useTasks(sessionId);
  useEffect(() => {
    let gone = false;
    const printed = printedBySession.get(sessionId) ?? new Map<string, string>();
    printedBySession.set(sessionId, printed);
    const open = (task: Task) =>
      task.kind === 'command' && CREATES.test(task.detail) && !addresses(printed.get(rowKey(task)) ?? '').length;
    const read = (task: Task) =>
      void call('session/backgroundTerminals/read', { sessionId, processId: task.id }).then(
        (answer) => {
          printed.set(rowKey(task), answer.output ?? '');
          if (!gone) drawn((n) => n + 1);
        },
        () => {},
      );
    for (const task of [...running, ...finished]) {
      if (open(task) && !replaced(task, { running, finished })) read(task);
    }
    const timer = running.some(open) && setInterval(() => running.filter(open).forEach(read), READ_AGAIN_MS);
    return () => {
      gone = true;
      if (timer) clearInterval(timer);
    };
  }, [sessionId, running, finished]);
  return printedBySession.get(sessionId)?.values() ?? [];
}

/** The addresses of the pull requests a session opened, its background commands' too. */
export function useOpenedPullRequests(sessionId: string, transcript: TranscriptState | null): string[] {
  return openedPullRequests(transcript?.turns ?? [], usePrintedInBackground(sessionId));
}

export function PullRequests({ urls, transcript }: { urls: string[]; transcript: TranscriptState | null }) {
  const turnRunning = Boolean(transcript && runningTurn(transcript));
  const known = usePullRequests(urls, turnRunning);
  if (!urls.length) return null;
  return (
    <ul className="card-tasks card-prs" data-testid="pull-requests">
      {urls.map((url) => (
        <PullRequestRow key={url} url={url} answer={known.get(url)} />
      ))}
    </ul>
  );
}

function PullRequestRow({ url, answer }: { url: string; answer: PullRequestAnswer | undefined }) {
  const { mark, text } = pullRequestStatus(answer);
  const read = answer && !('problem' in answer) ? answer : null;
  const number = `#${url.split('/').pop()}`;
  return (
    <li>
      <a className="card-task card-pr" href={url} target="_blank" rel="noreferrer" title={`${read?.title ?? 'Pull request'}\n${url}`}>
        <span className={`card-pr-icon ${read?.state ?? ''}`}>
          <PullRequestIcon />
        </span>
        <span className="card-task-text">
          <span className="card-pr-title">{read?.title ?? 'Pull request'}</span>
          <span className="meta">
            {number} · {read?.draft && read.state === 'open' && 'Draft · '}
            {mark === 'running' && <span className="card-task-spinner" aria-hidden />}
            {(mark === 'passed' || mark === 'failed') && (
              <span className={`card-pr-mark ${mark}`}>{mark === 'passed' ? <CheckIcon size={13} /> : <CrossIcon size={13} />}</span>
            )}
            <span className={mark === 'failed' ? 'failed' : undefined}>{text}</span>
          </span>
        </span>
        <OpenOutIcon size={14} />
      </a>
    </li>
  );
}
