// The sub-agent pane, as Claude Code's desktop app opens one from its tasks
// pane ("Click any entry to see its output in the subagent pane or stop
// it"): a sub-agent's own session, its turns drawn by the conversation's
// view and followed live, with Stop while it runs and a box whose text goes
// to the agent (what you type in an open sub-agent goes
// to it, as Claude Code's). The text reaches it at its next step, as
// `SendMessage` reaches a background agent: `turn/steer` to its session.
import { useEffect, useState } from 'react';
import { call, type RpcMessage } from './bridge';
import { promptParts } from './comments';
import { Conversation } from './Conversation';
import type { Task } from './BackgroundTasks';
import { fromSession, overRead, runningTurn, type TranscriptState, type View, withEvents } from './transcript';

interface Props {
  task: Task;
  view: View;
}

export function SubAgentPane({ task, view }: Props) {
  const sessionId = task.sessionId ?? '';
  const [transcript, setTranscript] = useState<TranscriptState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [text, setText] = useState('');
  const [sent, setSent] = useState<string | null>(null);

  // Its turns as they stand (a running one's items so far, open ones
  // included), then as they go on: its session's messages reach this
  // window with its parent's.
  useEffect(() => {
    if (!sessionId) return;
    let queued: RpcMessage[] = [];
    const stop = window.koda.onMessages((batch: RpcMessage[]) => {
      setTranscript((state) => {
        if (state) return withEvents(state, batch);
        queued = [...queued, ...batch];
        return state;
      });
    });
    void call('session/read', { sessionId, includeTurns: true }).then(
      // The read has a running turn's items so far, open ones included.
      (answer) => setTranscript(overRead(fromSession(answer.session), queued)),
      (e: Error) => setError(e.message),
    );
    return stop;
  }, [sessionId]);

  const running = transcript ? runningTurn(transcript) : undefined;
  const send = () => {
    const message = text.trim();
    if (!message || !running) return;
    setError(null);
    call('turn/steer', { sessionId, expectedTurnId: running.id, input: promptParts(message) }).then(
      () => {
        setText('');
        setSent(message);
      },
      (e: Error) => setError(e.message),
    );
  };
  const stop = () => {
    if (!running) return;
    void call('turn/interrupt', { sessionId, turnId: running.id }).catch((e: Error) => setError(e.message));
  };

  return (
    <div className="side-chat sub-agent" data-testid="sub-agent-pane">
      <div className="sub-agent-head">
        <strong>{task.agentName ?? 'Sub-agent'}</strong>
        <span className="meta"> · {running ? 'Running' : transcript ? 'Finished' : 'Opening…'}</span>
        <span className="spacer" />
        {running && <button onClick={stop}>Stop</button>}
      </div>
      {error && <p className="problem">{error}</p>}
      {transcript && transcript.turns.length > 0 ? (
        <Conversation transcript={transcript} view={view} />
      ) : (
        <p className="side-chat-empty">{transcript ? 'No turns yet' : 'Opening…'}</p>
      )}
      <div className="bottom">
        {sent && running && <p className="meta">Sent; the agent reads it at its next step.</p>}
        <div className="sub-agent-box">
          <textarea
            rows={2}
            aria-label="Message to the sub-agent"
            placeholder={running ? `Message ${task.agentName ?? 'the agent'}` : 'This agent has finished.'}
            disabled={!running}
            value={text}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault();
                send();
              }
            }}
          />
          <button className="primary" disabled={!running || !text.trim()} onClick={send}>
            Send
          </button>
        </div>
      </div>
    </div>
  );
}
