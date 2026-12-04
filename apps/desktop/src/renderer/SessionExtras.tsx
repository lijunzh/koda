// More of a session's controls: its goal's indicator (as Claude Code's
// `◎ /goal active`), the commands and agents running in the background, and
// forking it.
import { useCallback, useEffect, useState } from 'react';
import type { BackgroundTerminalsListResponse, Goal } from '../protocol/types.gen';
import { call, type RpcMessage } from './bridge';
import { SHOW_GOAL } from './commands';
import { type Notice, workedFor } from './transcript';

const GOAL_STATUS: Record<Goal['status'], string> = {
  active: 'active',
  paused: 'paused',
  blocked: 'blocked',
  budgetLimited: 'out of budget',
  complete: 'done',
};

/**
 * The session's goal while it is set and not yet met, as Claude Code shows
 * one: `◎ /goal active` and how long it has run, above the prompt box.
 * Clicking it shows what `/goal` alone shows (the goal, its time and tokens,
 * the last check), with Pause, Resume and Clear. A goal is set with `/goal`.
 */
export function GoalIndicator({ sessionId, goal, lastCheck }: { sessionId: string; goal: Goal | null; lastCheck: Notice | null }) {
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = (p: Promise<unknown>) => p.then(() => setError(null), (e: Error) => setError(e.message));
  // `/goal` alone opens it.
  useEffect(() => {
    const show = (e: Event) => (e as CustomEvent<string>).detail === sessionId && setOpen(true);
    window.addEventListener(SHOW_GOAL, show);
    return () => window.removeEventListener(SHOW_GOAL, show);
  }, [sessionId]);
  if (!goal || goal.status === 'complete') return null;
  const used = goal.tokenBudget ? `${goal.tokensUsed.toLocaleString()} of ${goal.tokenBudget.toLocaleString()} tokens` : `${goal.tokensUsed.toLocaleString()} tokens`;
  return (
    <div className="goal-indicator" data-testid="goal">
      <button className="goal-pill" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        ◎ /goal {GOAL_STATUS[goal.status]} · {workedFor(goal.timeUsedSeconds * 1000)}
      </button>
      {open && (
        <div className="goal-details" data-testid="goal-details">
          <p>
            <strong>{goal.objective}</strong>
          </p>
          <p className="meta">
            {GOAL_STATUS[goal.status]} · {used} · {workedFor(goal.timeUsedSeconds * 1000)}
          </p>
          {lastCheck && (
            <p className="meta">
              {lastCheck.text}
              {lastCheck.detail ? ` ${lastCheck.detail}` : ''}
            </p>
          )}
          <div className="actions">
            {goal.status === 'active' && <button onClick={() => void run(call('session/goal/set', { sessionId, status: 'paused' }))}>Pause</button>}
            {(goal.status === 'paused' || goal.status === 'blocked' || goal.status === 'budgetLimited') && (
              <button onClick={() => void run(call('session/goal/set', { sessionId, status: 'active' }))}>Resume</button>
            )}
            <button onClick={() => void run(call('session/goal/clear', { sessionId }))}>Clear</button>
            {error && <span className="problem">{error}</span>}
          </div>
        </div>
      )}
    </div>
  );
}

/** What runs in the background: the model's commands and agents, each with Stop. */
export function Background({ sessionId }: { sessionId: string }) {
  const [list, setList] = useState<BackgroundTerminalsListResponse | null>(null);
  const [open, setOpen] = useState(false);
  const refresh = useCallback(() => {
    call('session/backgroundTerminals/list', { sessionId }).then(setList, () => setList(null));
  }, [sessionId]);

  useEffect(() => {
    refresh();
    // What starts or ends them comes as these; the list is read again after each.
    return window.koda.onMessages((batch: RpcMessage[]) => {
      const mine = batch.some((m) => {
        const p = m.params as { sessionId?: string } | undefined;
        return (
          p?.sessionId === sessionId &&
          (m.method === 'item/completed' || m.method === 'turn/completed' || m.method === 'session/backgroundTerminals/exited')
        );
      });
      if (mine) refresh();
    });
  }, [sessionId, refresh]);

  const agents = list?.agents ?? [];
  const count = (list?.data.length ?? 0) + agents.length;
  if (!count) return null;
  return (
    <span className="background" data-testid="background">
      <button onClick={() => setOpen(!open)}>{count} in the background</button>
      {open && (
        <ul className="background-list">
          {list!.data.map((t) => (
            <li key={t.processId}>
              <code>{t.command}</code> <span className="meta">{workedFor(Date.now() - t.startedAt)}</span>{' '}
              <button onClick={() => void call('session/backgroundTerminals/terminate', { sessionId, processId: t.processId }).finally(refresh)}>
                Stop
              </button>
            </li>
          ))}
          {agents.map((a) => (
            <li key={a.agentId}>
              🤖 {a.agentName} <span className="meta">{a.prompt.length > 60 ? `${a.prompt.slice(0, 59)}…` : a.prompt}</span>{' '}
              <button onClick={() => void call('session/backgroundTerminals/terminate', { sessionId, processId: a.agentId }).finally(refresh)}>
                Stop
              </button>
            </li>
          ))}
        </ul>
      )}
    </span>
  );
}
