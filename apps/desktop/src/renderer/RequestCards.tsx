// What Koda is waiting on you for, above the prompt box: an approval, a
// question, the loop cap, or an MCP server's request. The choices are the
// TUI's (y, s, n, f, esc), as buttons.
import { createContext, Fragment, type RefObject, useContext, useEffect, useRef, useState } from 'react';
import { call } from './bridge';
import { DiffText } from './Markdown';
import { elicitationEscape, formContent, formFields, networkAnswers, sessionGrant, type Pending } from './requests';
import { pauseActiveGoal } from './stop';

interface Props {
  requests: Pending[];
  onAnswer(id: number | string, result: unknown): Promise<void>;
}

/** The oldest request first: one at a time, as the TUI asks them. */
export function Requests({ requests, onAnswer }: Props) {
  const first = requests[0];
  if (!first) return null;
  return (
    <div className="requests" data-testid="request">
      {requests.length > 1 && <div className="meta">{requests.length - 1} more waiting</div>}
      <RequestCard key={String(first.id)} request={first} onAnswer={(result) => onAnswer(first.id, result)} />
    </div>
  );
}

function RequestCard({ request, onAnswer }: { request: Pending; onAnswer(result: unknown): Promise<void> }) {
  const [error, setError] = useState<string | null>(null);
  const element = useRef<HTMLDivElement>(null);
  const send = (result: unknown) => onAnswer(result).catch((e: Error) => setError(e.message));
  const card = (() => {
    switch (request.method) {
      case 'item/toolCall/requestApproval':
        return <Approval params={request.params} send={send} />;
      case 'item/tool/requestUserInput':
        return <Question params={request.params} send={send} />;
      case 'turn/loopCap/requestDecision':
        return <LoopCap params={request.params} send={send} />;
      case 'mcpServer/elicitation/request':
        return <Elicitation params={request.params} send={send} />;
    }
  })();
  return (
    <>
      <div className="needs-input">
        <span className="needs-dot" aria-hidden />
        <span className="needs-label">Needs your input</span>
      </div>
      <div className={request.method === 'item/tool/requestUserInput' ? 'request-card asks' : 'request-card'} ref={element}>
        <CardElement.Provider value={element}>{card}</CardElement.Provider>
        {error && <p className="problem">{error}</p>}
      </div>
    </>
  );
}

type Send = (result: unknown) => Promise<void>;

/** The card on screen, so its keys can tell which pane they were pressed in. */
const CardElement = createContext<RefObject<HTMLDivElement | null> | null>(null);

/** Where a card's keys count: a session's pane, and a side chat inside it. */
const SCOPE = '[data-request-scope]';

/** Something open over the panes, which a key closes before it reaches a card. */
const COVERING = '[role="menu"], [role="dialog"], .overlay';

function isTextField(el: Element): boolean {
  if ((el as HTMLElement).isContentEditable) return true;
  const tag = el.tagName;
  if (tag === 'TEXTAREA' || tag === 'SELECT') return true;
  return tag === 'INPUT' && !['checkbox', 'radio', 'button', 'submit'].includes((el as HTMLInputElement).type);
}

/**
 * Whether a key is the card's to answer. A key belongs to the pane it was
 * pressed in, as keys in Claude Code's split view go to the pane in focus,
 * and the nearest thing that takes it wins: a key from the other pane, from
 * the side chat (or from the session around it), from a text field of its
 * own (Find, Rename, the terminal, an editor), or while a menu or dialog is
 * open, isn't the card's; nor is one something nearer already handled (the
 * / and @ lists, the prompt box taking back a prompt). The prompt box
 * itself leaves the key to the card, since that's where focus is when a
 * card comes up. With focus on nothing (after a button that answered went
 * away), the key goes to the pane in front.
 */
function cardOwnsKey(e: KeyboardEvent, card: HTMLElement): boolean {
  if (e.defaultPrevented || e.isComposing) return false;
  const doc = card.ownerDocument;
  const scope = card.closest(SCOPE);
  if (!scope) return false;
  const target = e.target as Element | null;
  if (!target || target === doc.body || target === doc.documentElement) {
    if (scope.parentElement?.closest(SCOPE)) return false;
    const pane = scope.closest('.pane');
    if (pane && !pane.classList.contains('focused') && doc.querySelectorAll('.pane').length > 1) return false;
  } else {
    if (target.closest(SCOPE) !== scope) return false;
    if (!card.contains(target) && isTextField(target) && !target.closest('[data-prompt-box]')) return false;
  }
  return Array.from(doc.querySelectorAll(COVERING)).every((open) => open.contains(card));
}

/**
 * Answer with `act` when `key` is pressed and the key is the card's. It
 * listens on the card's window, which hears a key after the page's own
 * handlers, so a list or field that took the key first (and said so with
 * `preventDefault`) wins; a menu or dialog listening on the window too may
 * hear it after the card, so `cardOwnsKey` looks for one open instead. A
 * popped-out side chat's card listens on its own window.
 */
function useCardKey(key: (e: KeyboardEvent) => boolean, act: () => void) {
  const card = useContext(CardElement);
  useEffect(() => {
    const view = card?.current?.ownerDocument.defaultView;
    if (!view) return;
    const onKey = (e: KeyboardEvent) => {
      if (!key(e) || !card?.current || !cardOwnsKey(e, card.current)) return;
      e.preventDefault();
      act();
    };
    view.addEventListener('keydown', onKey);
    return () => view.removeEventListener('keydown', onKey);
  });
}

/** Esc answers what the TUI's Esc does. */
function useEscape(onEscape: () => void) {
  useCardKey((e) => e.key === 'Escape', onEscape);
}

function Approval({ params, send }: { params: Extract<Pending, { method: 'item/toolCall/requestApproval' }>['params']; send: Send }) {
  const [feedback, setFeedback] = useState<string | null>(null);
  // Esc stops the turn, pausing an active goal first, as the TUI's Esc does
  // (the turn waits on this answer, so it can't end on its own meanwhile);
  // for a sub-agent's request it refuses just that call.
  useEscape(() => {
    if (params.agent) return void send({ decision: 'decline' });
    void pauseActiveGoal(call, params.sessionId).then(() => send({ decision: 'cancel' }));
  });
  const what = params.command ?? params.detail;
  const grant = sessionGrant(params);
  const network = networkAnswers(params);
  return (
    <>
      {params.agent && <div className="request-agent">🤖 {params.agent.name}{params.agent.id ? ` ${params.agent.id}` : ''} asks</div>}
      <div className="request-head">
        <strong>{params.tool}</strong> <code>{what}</code>
      </div>
      {params.outsideSandbox && (
        <div className="request-warning">
          ⚠ outside the sandbox{params.reason ? <span className="meta"> · why: {params.reason}</span> : null}
        </div>
      )}
      {params.networkApprovalContext && (
        <div className="request-warning">
          Wants to reach <code>{params.networkApprovalContext.host}</code>, which isn't on the allowed list
        </div>
      )}
      {!params.outsideSandbox && params.reason && <div className="meta">why: {params.reason}</div>}
      {(params.changes ?? []).map((change) => (
        <pre key={change.path} className="tool-diff">
          <DiffText text={change.diff} />
        </pre>
      ))}
      {feedback === null ? (
        <div className="actions">
          <button className="primary" onClick={() => void send(network ? network.yes : { decision: 'accept' })}>
            Yes
          </button>
          {network ? (
            <button onClick={() => void send(network.always)}>
              Yes, and don't ask again for <code>{network.host}</code>
            </button>
          ) : params.allowForSession && (
            <button onClick={() => void send({ decision: 'acceptForSession' })}>
              Yes, and don't ask again for {grant.before}
              {grant.code?.map((name, i) => (
                <Fragment key={name}>
                  {i > 0 && ', '}
                  <code>{name}</code>
                </Fragment>
              ))}
              {grant.after}
            </button>
          )}
          <button onClick={() => void send({ decision: 'decline' })}>No</button>
          {!params.background && <button onClick={() => setFeedback('')}>No, and tell Koda what to do instead</button>}
          <span className="meta">esc to {params.agent ? 'refuse' : 'stop'}</span>
        </div>
      ) : (
        <div className="actions column">
          <textarea
            autoFocus
            rows={2}
            aria-label="What Koda should do instead"
            value={feedback}
            onChange={(e) => setFeedback(e.target.value)}
            // Esc leaves the text box, as it does any other, and goes Back to
            // the choices; the TUI's feedback line stops the turn instead,
            // which a second Esc, back at the choices, does here.
            onKeyDown={(e) => {
              if (e.key === 'Escape' && !e.nativeEvent.isComposing) {
                e.preventDefault();
                setFeedback(null);
              }
            }}
          />
          <div className="actions">
            <button
              className="primary"
              disabled={!feedback.trim()}
              onClick={() => void send({ decision: { declineWithFeedback: { feedback: feedback.trim() } } })}
            >
              Send
            </button>
            <button onClick={() => setFeedback(null)}>Back</button>
          </div>
        </div>
      )}
    </>
  );
}

/** The letter a choice goes by: A, B, C… */
const letter = (i: number) => String.fromCharCode(65 + i);

/**
 * The model's question, as Claude Code's desktop app asks one: a lettered
 * choice per row, each with what it means, and "Something else" to type an
 * answer. A click answers. The first choice, the one the model recommends,
 * starts marked, as in Codex's `request_user_input`, so Cmd+Enter takes it;
 * a choice's letter answers too, except while typing. Esc skips.
 */
function Question({ params, send }: { params: Extract<Pending, { method: 'item/tool/requestUserInput' }>['params']; send: Send }) {
  const options = params.options;
  // The marked choice's index; `options.length` is "Something else".
  const [marked, setMarked] = useState(0);
  const [other, setOther] = useState('');
  const answer = (text: string) => {
    if (text) void send({ answer: text });
  };
  useEscape(() => void send({ answer: '' }));
  // Cmd+Enter takes the marked one, from the same places Esc skips.
  useCardKey((e) => e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !e.repeat, () => answer(options[marked]?.label ?? other.trim()));
  const pressed = (e: KeyboardEvent) => {
    if (e.repeat || e.metaKey || e.ctrlKey || e.altKey || (e.target && isTextField(e.target as Element))) return -1;
    const at = e.key.length === 1 ? e.key.toUpperCase().charCodeAt(0) - 65 : -1;
    // The last letter is "Something else": there is none without choices.
    return options.length > 0 && at <= options.length ? at : -1;
  };
  const picked = useRef(-1);
  const box = useRef<HTMLInputElement>(null);
  useCardKey((e) => (picked.current = pressed(e)) >= 0, () => {
    if (picked.current < options.length) answer(options[picked.current].label);
    else box.current?.focus();
  });
  return (
    <div className="question">
      <div className="question-text">{params.question}</div>
      <div role="group" aria-label={params.question}>
        {options.map((option, i) => (
          <button
            key={`${i}-${option.label}`}
            className="choice"
            aria-current={marked === i ? 'true' : undefined}
            onFocus={() => setMarked(i)}
            // Not a double click's second: the next question may be under the pointer by then.
            onClick={(e) => e.detail <= 1 && answer(option.label)}
          >
            <span className="choice-letter" aria-hidden>
              {letter(i)}
            </span>
            <span className="choice-text">
              {option.label}
              {option.description && <span className="choice-description">{option.description}</span>}
            </span>
          </button>
        ))}
        <label className="choice other" aria-current={marked === options.length ? 'true' : undefined}>
          {options.length > 0 && (
            <span className="choice-letter" aria-hidden>
              {letter(options.length)}
            </span>
          )}
          <input
            ref={box}
            aria-label="Your answer"
            placeholder={options.length ? 'Something else' : 'Type your answer'}
            value={other}
            onFocus={() => setMarked(options.length)}
            // Left empty, it is no answer for Cmd+Enter to take.
            onBlur={() => !other.trim() && setMarked(0)}
            onChange={(e) => setOther(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.metaKey && !e.ctrlKey && !e.nativeEvent.isComposing) answer(other.trim());
            }}
          />
        </label>
      </div>
    </div>
  );
}

function LoopCap({ params, send }: { params: Extract<Pending, { method: 'turn/loopCap/requestDecision' }>['params']; send: Send }) {
  // Esc ends the turn, pausing an active goal first, as the TUI's Esc does.
  useEscape(() => void pauseActiveGoal(call, params.sessionId).then(() => send({ decision: 'stop' })));
  return (
    <>
      <div className="request-head">
        ⚠ Koda has taken {params.cap} steps in this turn. Go on?
      </div>
      {params.recentTools.length > 0 && <div className="meta">Lately: {params.recentTools.join(', ')}</div>}
      <div className="actions">
        <button className="primary" onClick={() => void send({ decision: 'continue50' })}>
          50 more
        </button>
        <button onClick={() => void send({ decision: 'continue200' })}>200 more</button>
        <button onClick={() => void send({ decision: 'stop' })}>Stop</button>
      </div>
    </>
  );
}

function Elicitation({
  params,
  send,
}: {
  params: Extract<Pending, { method: 'mcpServer/elicitation/request' }>['params'];
  send: Send;
}) {
  const fields = params.url ? [] : formFields(params.requestedSchema);
  const [values, setValues] = useState<Record<string, string | boolean>>({});
  useEscape(() => void send(elicitationEscape(params)));
  let host = '';
  try {
    host = params.url ? new URL(params.url).host : '';
  } catch {
    // Not a URL: shown as text.
  }
  const content = formContent(fields, values);
  return (
    <>
      <div className="request-head">
        <strong>{params.serverName}</strong> {params.message}
      </div>
      {params.url ? (
        <p>
          It asks you to open{' '}
          <a href={params.url} target="_blank" rel="noreferrer" title={params.url}>
            {host || params.url}
          </a>
          , then say when you're done.
        </p>
      ) : (
        <div className="form">
          {fields.map((field) => (
            <label key={field.name} title={field.description}>
              <span>
                {field.title}
                {field.required ? ' *' : ''}
              </span>
              {field.kind === 'boolean' ? (
                <input
                  type="checkbox"
                  checked={Boolean(values[field.name])}
                  onChange={(e) => setValues({ ...values, [field.name]: e.target.checked })}
                />
              ) : field.kind === 'enum' ? (
                <select value={String(values[field.name] ?? '')} onChange={(e) => setValues({ ...values, [field.name]: e.target.value })}>
                  <option value="">—</option>
                  {field.options.map((o) => (
                    <option key={o}>{o}</option>
                  ))}
                </select>
              ) : (
                <input
                  inputMode={field.kind === 'string' ? undefined : 'decimal'}
                  value={String(values[field.name] ?? '')}
                  onChange={(e) => setValues({ ...values, [field.name]: e.target.value })}
                />
              )}
            </label>
          ))}
        </div>
      )}
      <div className="actions">
        <button
          className="primary"
          disabled={!params.url && content === null}
          onClick={() => void send(params.url ? { action: 'accept' } : { action: 'accept', content })}
        >
          {params.url ? 'Done' : 'Send'}
        </button>
        <button onClick={() => void send({ action: 'decline' })}>Decline</button>
        <button onClick={() => void send({ action: 'cancel' })}>Cancel</button>
      </div>
    </>
  );
}
