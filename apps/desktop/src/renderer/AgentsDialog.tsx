// `/agents`: the sub-agents the model can call in this session, as Claude
// Code's `/agents` lists them by where they're defined, from the server's
// `agent/list` (Koda's built-ins, the user's `agents/`, the project's
// `.koda/agents/`). A project's overrides a user's, which overrides a
// built-in one of the same name.
import { useEffect, useState } from 'react';
import type { AgentInfo } from '../protocol/types.gen';
import { call } from './bridge';

const WHERE: Record<AgentInfo['source'], string> = {
  builtin: 'Built in',
  user: 'Yours',
  project: 'This project',
};

export function AgentsDialog({ sessionId, onClose }: { sessionId: string; onClose(): void }) {
  const [agents, setAgents] = useState<AgentInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    call('agent/list', { sessionId }).then(
      (answer) => live && setAgents(answer.data),
      (e: Error) => live && setError(e.message),
    );
    return () => {
      live = false;
    };
  }, [sessionId]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose();
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);
  const groups = (['project', 'user', 'builtin'] as const)
    .map((source) => ({ source, list: (agents ?? []).filter((a) => a.source === source) }))
    .filter((g) => g.list.length);
  return (
    <div className="overlay" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="mcp-dialog" role="dialog" aria-modal="true" aria-label="Agents" data-testid="agents-dialog">
        <header>
          <strong>Agents</strong>
          <button onClick={onClose}>Close</button>
        </header>
        <div className="mcp-body">
          {error && <p className="problem">{error}</p>}
          {!agents && !error && <p className="meta">…</p>}
          {groups.map((g) => (
            <section key={g.source} className="agents-group">
              <h3>{WHERE[g.source]}</h3>
              <ul className="mcp-list">
                {g.list.map((agent) => (
                  <li key={agent.name} data-testid="agent-row">
                    <code>{agent.name}</code>
                    <span className="meta"> {agent.description}</span>
                  </li>
                ))}
              </ul>
            </section>
          ))}
          <p className="meta">
            Add one as a JSON file in this project&apos;s <code>.koda/agents/</code>, or in Koda&apos;s <code>agents/</code> for every project.
          </p>
        </div>
      </div>
    </div>
  );
}
