// The projects as the server has them, and what a project's page and its row in
// the sidebar say of its threads.
import { useEffect, useRef, useState } from 'react';
import type { Project } from '../protocol/types.gen';
import { call } from './bridge';
import { type ListedThread, statusLabel, type ThreadsState } from './threads';

/** The groups of a project's page, in their order. Archived threads are a list of their own. */
export type Group = 'needsYou' | 'working' | 'idle';

/**
 * Where a thread stands. One that waits for an answer needs the user, and so
 * does one whose turn ended with a question, a plan to approve or an error
 * (`Thread.summary`).
 */
export function groupOf(thread: Pick<ListedThread, 'status' | 'summary'>): Group {
  const label = statusLabel(thread.status);
  if (label === 'needs you') return 'needsYou';
  if (label === 'working') return 'working';
  return thread.summary?.needsUser ? 'needsYou' : 'idle';
}

/** Project `id`'s threads, the latest first. */
export function threadsIn(threads: ThreadsState, id: string): ListedThread[] {
  return [...threads.byId.values()].filter((t) => t.projectId === id).sort((a, b) => b.updatedAt - a.updatedAt);
}

/** What a project's row in the sidebar shows: how many threads need the user, else that some work, else that there is something new. */
export function markOf(threads: readonly ListedThread[], unread: ReadonlySet<string>): { needs: number; working: boolean; unread: boolean } {
  const groups = threads.map(groupOf);
  return {
    needs: groups.filter((g) => g === 'needsYou').length,
    working: groups.includes('working'),
    unread: threads.some((t) => unread.has(t.id)),
  };
}

/** The folder a project's threads start in. */
export const mainFolder = (project: Project): string | null => project.roots[0]?.path ?? null;

/** How long ago `at` (Unix seconds) was, as short as a list has room for. */
export function ago(at: number, now = Date.now() / 1000): string {
  const minutes = Math.floor(Math.max(0, now - at) / 60);
  if (minutes < 1) return 'now';
  if (minutes < 60) return `${minutes}m`;
  if (minutes < 24 * 60) return `${Math.floor(minutes / 60)}h`;
  return `${Math.floor(minutes / (24 * 60))}d`;
}

/** A line of the model's Markdown as plain text, for a list. */
export function plain(line: string): string {
  return line
    .replace(/^(#{1,6}|[-*>]|\d+\.)\s+/, '')
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, '$1')
    .replace(/(\*\*|__|`)(.+?)\1/g, '$2');
}

/**
 * Where a thread picked on a project's page opens: beside the page, or in the
 * pane that shows the one picked before. With no room for another pane, the one
 * next to the page gives its own. `page` is the key of the page's pane; null
 * when that is gone, as when it was closed while the thread started.
 */
export function besidePage(panes: ReadonlyArray<{ key: number; from?: number }>, page: number, most: number): { pane: number; beside: boolean } | null {
  const at = panes.findIndex((p) => p.key === page);
  if (at < 0) return null;
  const before = panes.findIndex((p) => p.from === page);
  if (before >= 0) return { pane: before, beside: false };
  if (panes.length < most) return { pane: at, beside: true };
  return { pane: at + 1 < panes.length ? at + 1 : at - 1, beside: false };
}

/** Which project a moved one goes before, one place up or down; undefined when it can't. `null` is last. */
export function moveBefore(projects: readonly Project[], id: string, step: -1 | 1): string | null | undefined {
  const at = projects.findIndex((p) => p.id === id);
  if (at < 0 || at + step < 0 || at + step >= projects.length) return undefined;
  return step < 0 ? projects[at - 1].id : (projects[at + 2]?.id ?? null);
}

/** `projects` with `id` before `before`, or last. */
export function placed(projects: readonly Project[], id: string, before: string | null): Project[] {
  const moved = projects.filter((p) => p.id === id);
  const others = projects.filter((p) => p.id !== id);
  const at = before === null ? others.length : others.findIndex((p) => p.id === before);
  return at < 0 ? [...projects] : [...others.slice(0, at), ...moved, ...others.slice(at)];
}

/** The projects in the user's order; null until they were listed. */
export interface Projects {
  projects: Project[] | null;
  /** Put `id` before `before`, or last: shown at once, then told to the server. */
  move(id: string, before: string | null): void;
}

/**
 * The projects in the user's order, asked for on each connection (`on` counts
 * them) and again when one changes.
 */
export function useProjects(connected: boolean, on: number): Projects {
  const [projects, setProjects] = useState<Project[] | null>(null);
  const asking = useRef<() => void>(() => {});
  // Moves the server hasn't answered, and all there were: a list asked for
  // before one of them would put the project back.
  const moving = useRef(0);
  const moves = useRef(0);
  useEffect(() => {
    if (!connected) return;
    let live = true;
    let busy = false;
    let again = false;
    const ask = async () => {
      // One that changes while they are listed has them listed once more, and
      // the last move to be answered lists them itself.
      if (moving.current) return;
      if (busy) return void (again = true);
      busy = true;
      do {
        again = false;
        const before = moves.current;
        const listed = await call('project/list', {}).catch(() => null);
        if (live && listed && !moving.current && moves.current === before) setProjects(listed.data);
      } while (live && again);
      busy = false;
    };
    asking.current = () => void ask();
    const stop = window.koda.onMessages((batch) => {
      if (batch.some((message) => message.method === 'project/changed')) void ask();
    });
    void ask();
    return () => {
      live = false;
      stop();
    };
  }, [connected, on]);
  const move = (id: string, before: string | null) => {
    setProjects((now) => now && placed(now, id, before));
    moves.current += 1;
    moving.current += 1;
    const answered = () => {
      moving.current -= 1;
      asking.current();
    };
    call('project/move', { projectId: id, ...(before === null ? {} : { beforeProjectId: before }) }).then(answered, answered);
  };
  return { projects, move };
}
