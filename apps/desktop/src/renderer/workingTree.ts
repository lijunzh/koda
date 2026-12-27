// What a thread's working tree changes against the closest commit a remote
// has (`gitDiffToRemote`), as Claude Code's desktop app heads its Changes
// pane "main → working tree": everything changed, the thread's commands'
// and sub-agents' edits included, where a turn's diff has only Koda's own.
// Read when the thread opens, when a turn ends, a moment after Koda's own
// edits, and when the window comes back to the front, since a command or
// another program may have changed files meanwhile.
import { useCallback, useEffect, useRef, useState } from 'react';
import { type DiffFile, parseDiff, type TurnDiffs } from './diffs';
import { runningTurn, type TranscriptState } from './transcript';

export interface WorkingTree {
  /** The commit compared against. */
  sha: string;
  /** The remote branch it is on (`origin/main`), or null when it is `HEAD`. */
  baseRef: string | null;
  files: DiffFile[];
  /** New files that are left out, past the server's limit. */
  leftOut: number;
}

export interface WorkingTreeState {
  /** The latest answer; null before the first, or outside a repository. */
  tree: WorkingTree | null;
  error: string | null;
  /** Read it again now (the Changes pane's Refresh). */
  refresh(): void;
}

/** What the comparison is, as the Changes pane's menu names it. */
export function treeLabel(tree: WorkingTree): string {
  return `${tree.baseRef ?? 'HEAD'} → working tree`;
}

/** How long after Koda's latest edit the tree is read again. */
const AFTER_EDIT_MS = 1500;

/**
 * The working tree's changes for `threadId`, kept current. `enabled` is
 * false outside a repository (the thread has no `gitInfo`) and for an
 * archived thread, which reads nothing.
 */
export function useWorkingTree(
  threadId: string,
  enabled: boolean,
  transcript: TranscriptState | null,
  diffs: TurnDiffs,
): WorkingTreeState {
  const [state, setState] = useState<Omit<WorkingTreeState, 'refresh'>>({ tree: null, error: null });
  // The newest read: an older answer that comes later is dropped.
  const asked = useRef(0);

  const refresh = useCallback(() => {
    if (!enabled) return;
    const ask = ++asked.current;
    window.koda.workingTreeDiff({ threadId }).then(
      (answer) => {
        if (ask !== asked.current) return;
        setState({ tree: { sha: answer.sha, baseRef: answer.baseRef ?? null, files: parseDiff(answer.diff), leftOut: answer.untrackedLeftOut ?? 0 }, error: null });
      },
      (e: Error) => ask === asked.current && setState((now) => ({ tree: now.tree, error: e.message })),
    );
  }, [threadId, enabled]);

  // Another thread, or the repository appearing: start over.
  useEffect(() => {
    setState({ tree: null, error: null });
    refresh();
  }, [refresh]);

  // A turn ended: what its commands did is on disk now.
  const running = transcript ? runningTurn(transcript)?.id : undefined;
  const was = useRef(running);
  useEffect(() => {
    if (was.current && !running) refresh();
    was.current = running;
  }, [running, refresh]);

  // Koda's own edits, a moment after the latest.
  const first = useRef(true);
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    const timer = setTimeout(refresh, AFTER_EDIT_MS);
    return () => clearTimeout(timer);
  }, [diffs, refresh]);

  // Back to the window: files may have changed elsewhere.
  useEffect(() => {
    window.addEventListener('focus', refresh);
    return () => window.removeEventListener('focus', refresh);
  }, [refresh]);

  return { ...state, refresh };
}
