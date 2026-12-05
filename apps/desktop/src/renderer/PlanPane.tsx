// The Plan pane, in the side panel, as Claude Code's desktop app has one
// ("To open Background tasks or Plan, select it from the side panel or the ⋮
// menu once the session has something to show in it"): the plan Plan mode
// proposed, with the TUI's question, Implement this plan? Yes switches to
// Auto (asking first, as switching always does) and sends "Implement the
// plan.", as the TUI's does; the running turn's checklist, while it has one.
import { useState } from 'react';
import { call } from './bridge';
import type { ControlsState } from './controls';
import { Markdown } from './Markdown';
import type { ProposedPlan } from './transcript';
import { ListIcon } from './Icons';
import { EmptyPane } from './EmptyPane';

interface Props {
  sessionId: string;
  controls: ControlsState | null;
  plan: ProposedPlan | null;
}

/** What Yes sends, the TUI's words. */
export const IMPLEMENT = 'Implement the plan.';

export function PlanPane({ sessionId, controls, plan }: Props) {
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const steps = controls?.plan ?? [];
  const implement = async () => {
    setSending(true);
    setError(null);
    try {
      // Auto asks first in the system's dialog; a no leaves things as they are.
      if (controls?.settings?.mode !== 'auto' && !(await window.koda.setMode(sessionId, 'auto'))) return;
      await call('turn/start', { sessionId, input: [{ type: 'text', text: IMPLEMENT }] });
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setSending(false);
    }
  };
  if (!plan && !steps.length) {
    return (
      <EmptyPane icon={<ListIcon />}>No plan yet. In Plan mode, Koda proposes one here before it changes anything.</EmptyPane>
    );
  }
  return (
    <div className="plan-pane" data-testid="plan-pane">
      {steps.length > 0 && (
        <section>
          <h2>This turn</h2>
          <ol className="plan">
            {steps.map((step, i) => (
              <li key={i} className={`plan-step ${step.status}`}>
                <span aria-hidden>{step.status === 'completed' ? '✓' : step.status === 'inProgress' ? '◐' : '○'}</span> {step.step}
              </li>
            ))}
          </ol>
        </section>
      )}
      {plan && (
        <section>
          <h2>Proposed plan</h2>
          <Markdown text={plan.text} />
          <p className="plan-ask">Implement this plan?</p>
          <div className="actions">
            <button className="primary" disabled={sending} onClick={() => void implement()}>
              Yes, implement it
            </button>
          </div>
          <p className="meta">Or reply in the prompt box to keep planning.</p>
          {error && <p className="problem">{error}</p>}
        </section>
      )}
    </div>
  );
}
