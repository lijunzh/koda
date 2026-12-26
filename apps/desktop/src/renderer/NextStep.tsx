// The next-step box under the thread's last turn, as Claude Code's desktop
// app draws it: the turn's recap, dimmed, the one question, and a button per
// answer, the recommended one first and primary (Cmd+Enter). A button sends
// its words as the next prompt. The box goes when another turn starts, or
// with its close button.
import { useEffect, useRef, useState } from 'react';
import { call } from './bridge';
import { draftOf } from './drafts';
import { CloseIcon } from './Icons';
import type { NextStep } from './transcript';

interface Props {
  threadId: string;
  step: NextStep;
  onClose(): void;
}

export function NextStepBox({ threadId, step, onClose }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const answer = async (text: string) => {
    if (sending) return;
    setSending(true);
    setError(null);
    try {
      // Not marked as typed: the model wrote it, and an address in typed text opens unasked.
      await call('turn/start', { threadId, input: [{ type: 'text', text }] });
    } catch (e) {
      setError((e as Error).message);
      setSending(false);
    }
  };

  // Cmd+Enter takes the recommended answer, from this thread's column, while
  // its prompt box is empty: with text or comments there, they are what goes.
  const first = step.answers[0];
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Enter' || !(e.metaKey || e.ctrlKey) || e.isComposing || e.repeat) return;
      const column = box.current?.closest('.conversation-column');
      const target = e.target as HTMLElement | null;
      if (!column || !target || !column.contains(target)) return;
      if (target instanceof HTMLTextAreaElement && (target.value.trim() || draftOf(threadId).comments.length)) return;
      if (target instanceof HTMLInputElement) return;
      // Dictating: what is said is what goes.
      if (target.closest('[data-dictating]')) return;
      e.preventDefault();
      e.stopPropagation();
      void answer(first);
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  });

  return (
    <div className="next-step" ref={box} data-testid="next-step" role="group" aria-label="Next step">
      <button className="icon-button next-step-close" aria-label="Close" title="Close" onClick={onClose}>
        <CloseIcon />
      </button>
      {step.recap && <p className="next-step-recap">{step.recap}</p>}
      <p className="next-step-ask">{step.ask}</p>
      <div className="next-step-answers">
        {step.answers.map((text, i) => (
          <button key={`${i}-${text}`} className={i === 0 ? 'primary' : undefined} disabled={sending} onClick={() => void answer(text)}>
            {text}
            {i === 0 && <span className="key-hint"> ⌘↵</span>}
          </button>
        ))}
      </div>
      {error && <p className="problem">{error}</p>}
    </div>
  );
}
