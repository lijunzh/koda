// The session's context use, as Claude Code's desktop app shows it: a small
// meter under the prompt box, beside the model, that opens what fills the
// window, where it compacts by itself, and Compact session.
import { useEffect, useRef, useState } from 'react';
import type { ContextBreakdown } from '../protocol/types.gen';
import { call } from './bridge';
import { autoCompactChoices, contextRows, lastCompactedAt, shownPath, tokenCount, untilAutoCompact, updatedAgo, usedPercent } from './context';
import type { ControlsState } from './controls';
import { ChevronDownIcon } from './Icons';
import { type Entry, MenuButton } from './Menu';
import { runningTurn, type TranscriptState } from './transcript';
import { windowOpen } from './useDialog';

interface Props {
  sessionId: string;
  folder: string | null;
  controls: ControlsState;
  transcript: TranscriptState | null;
  /** Compact the session; returns why it can't now, or null. */
  onCompact(): Promise<string | null>;
  /** Whether what it opens is open: `/context` opens it too. */
  open: boolean;
  onOpen(open: boolean): void;
}

export function ContextMeter({ sessionId, folder, controls, transcript, onCompact, open, onOpen }: Props) {
  const [error, setError] = useState<string | null>(null);
  // What fills the window, read again after each model call (its count
  // comes with the token usage), a change of model and a compaction.
  const [context, setContext] = useState<ContextBreakdown | null>(null);
  // Where sessions compact (config.toml's `model_auto_compact_token_limit`):
  // undefined until read, null for Koda's own. A change reads the context again.
  const [limit, setLimit] = useState<number | null | undefined>(undefined);
  const [limitSet, setLimitSet] = useState(0);
  useEffect(() => {
    void window.koda.autoCompactLimit().then(setLimit, () => setLimit(null));
  }, []);
  const pickLimit = (next: number | null) =>
    void window.koda.setAutoCompactLimit(next).then((now) => {
      setLimit(now);
      setLimitSet((n) => n + 1);
    }, (e: Error) => setError(e.message));
  useEffect(() => {
    let live = true;
    call('session/context/read', { sessionId }).then(
      (answer) => live && setContext(answer.context),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [sessionId, controls.tokens, controls.settings, limitSet]);

  // Opened, it takes the keys, so that Esc closes it and isn't the prompt
  // box's, which would stop a running turn; closed by a key, it gives them back.
  const anchor = useRef<HTMLSpanElement>(null);
  const popover = useRef<HTMLDivElement>(null);
  // Said of a turn that has ended by now, it goes.
  const running = transcript !== null && runningTurn(transcript) !== undefined;
  useEffect(() => {
    if (!running) setError(null);
  }, [running]);
  const close = useRef(onOpen);
  close.current = onOpen;
  useEffect(() => {
    if (!open) return;
    setError(null);
    const before = document.activeElement as HTMLElement | null;
    popover.current?.focus();
    const outside = (e: MouseEvent) => {
      if (!anchor.current?.contains(e.target as Node)) close.current(false);
    };
    // On the window: a pick in the Auto-compact menu leaves the focus on
    // nothing. An open menu takes the first Esc itself.
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented || windowOpen() || popover.current?.querySelector('[role="menu"]')) return;
      e.preventDefault();
      close.current(false);
    };
    window.addEventListener('mousedown', outside);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('mousedown', outside);
      window.removeEventListener('keydown', onKey);
      if (!document.activeElement || document.activeElement === document.body) before?.focus();
    };
  }, [open]);

  const used = context ? usedPercent(context) : controls.contextLeft === null ? null : 100 - controls.contextLeft;
  const label = used === null ? 'Context' : `Context: ${used}% used`;
  return (
    <span className="context-meter" ref={anchor}>
      <button
        className="menu-button meter-button"
        aria-label={label}
        title={label}
        aria-haspopup="dialog"
        aria-expanded={open}
        data-testid="context-meter"
        onClick={() => onOpen(!open)}
      >
        <span className="meter-track" aria-hidden>
          <span style={{ width: `${Math.min(100, used ?? 0)}%` }} className={used ? undefined : 'empty'} />
        </span>
      </button>
      {open && (
        <div
          ref={popover}
          className="context-popover"
          role="dialog"
          aria-label="Context"
          tabIndex={-1}
        >
          <h2>Context</h2>
          {context ? (
            <ContextCard context={context} folder={folder} limit={limit} onLimit={pickLimit} />
          ) : (
            <p className="meta">Known after the first reply.</p>
          )}
          {/* Claude's: what is left before the automatic compaction, beside
              Compact session, and when the session last compacted. */}
          <CompactRow
            until={untilAutoCompact(context, controls.tokens, controls.window)}
            compactedAt={transcript ? lastCompactedAt(transcript.turns) : null}
            onCompact={() => void onCompact().then(setError)}
          />
          {error && <p className="problem">{error}</p>}
        </div>
      )}
    </span>
  );
}

/** "370K until auto-compact" and Compact session; then "Compacted 4 hours ago". */
function CompactRow({ until, compactedAt, onCompact }: { until: number | null; compactedAt: number | null; onCompact: () => void }) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 30_000);
    return () => clearInterval(tick);
  }, []);
  return (
    <>
      <p className="card-row between compact-row">
        {until !== null ? (
          <span className="meta" data-testid="until-compact" title="Koda compacts the conversation once it reaches 85% of the window">
            {tokenCount(until)} until auto-compact
          </span>
        ) : (
          <span />
        )}
        <button title="Summarize the conversation so far, to free context" onClick={onCompact}>
          Compact session
        </button>
      </p>
      {compactedAt !== null && (
        <p className="meta context-note" data-testid="compacted-at">
          Compacted {updatedAgo(Math.max(0, now - compactedAt))}
        </p>
      )}
    </>
  );
}

/**
 * Claude's "Auto-compact at" row: the limit in a menu, with what lowering it
 * does under it. Choices at or under what is used would compact at once.
 */
function AutoCompactRow({ context, limit, onLimit }: { context: ContextBreakdown; limit: number | null; onLimit: (limit: number | null) => void }) {
  const choices = autoCompactChoices(context.contextWindow, context.used, limit);
  const shown = choices.find((choice) => choice.checked)?.label ?? 'Auto';
  const entries: Entry[] = choices.map((choice) => ({
    type: 'item',
    id: choice.limit === null ? 'auto' : String(choice.limit),
    label: choice.label,
    detail: choice.wouldCompactNow ? 'Would compact now' : undefined,
    checked: choice.checked,
    disabled: choice.wouldCompactNow,
    onPick: () => onLimit(choice.limit),
  }));
  return (
    <div className="auto-compact" data-testid="auto-compact">
      <p className="card-row between">
        <span>Auto-compact at</span>
        <MenuButton label="Auto-compact at" entries={entries} right className="menu-button auto-compact-button">
          <span data-testid="auto-compact-limit">{shown}</span>
          <ChevronDownIcon size={14} />
        </MenuButton>
      </p>
      <p className="meta auto-compact-note">Lower sends less with each request. Koda summarizes older messages sooner.</p>
    </div>
  );
}

/** How much is used, a bar, a row per category, then the MCP tools and memory files, as Claude Code lists them. */
function ContextCard({
  context,
  folder,
  limit,
  onLimit,
}: {
  context: ContextBreakdown;
  folder: string | null;
  limit: number | null | undefined;
  onLimit(limit: number | null): void;
}) {
  const rows = contextRows(context);
  const percent = usedPercent(context);
  const window = context.contextWindow;
  return (
    <div className="context" data-testid="context">
      <p className="card-row between">
        <span data-testid="context-left">{percent}% used</span>
        <span
          className="meta"
          title={
            context.lastCallInputTokens != null
              ? `Estimated, scaled to the provider's count of the last call (${tokenCount(context.lastCallInputTokens)})`
              : 'Estimated from the request'
          }
        >
          {tokenCount(context.used)} / {tokenCount(window)}
        </span>
      </p>
      <div className="context-bar" role="img" aria-label={`${percent}% of the context window used`}>
        {rows
          .filter((row) => row.inWindow && row.tokens > 0)
          .map((row) => (
            <span key={row.key} style={{ width: `${(row.tokens * 100) / Math.max(1, window)}%`, background: row.colour }} />
          ))}
      </div>
      {limit !== undefined && <AutoCompactRow context={context} limit={limit} onLimit={onLimit} />}
      <ul className="context-rows">
        {rows.map((row) => (
          <li key={row.key} className={row.deferred ? 'deferred' : undefined}>
            <span className="context-dot" style={{ background: row.colour }} />
            <span className="context-label">{row.label}</span>
            <span className="context-num">{tokenCount(row.tokens)}</span>
            <span className="context-num">{row.share}</span>
          </li>
        ))}
      </ul>
      {context.mcpTools.length > 0 && (
        <details className="context-items">
          <summary>
            <span>MCP tools</span>
            <span className="meta">{context.mcpTools.length}</span>
          </summary>
          <ul>
            {context.mcpTools.map((tool) => (
              <li key={tool.name} className={tool.deferred ? 'deferred' : undefined} title={tool.deferred ? 'Found through tool search, loaded only when found' : undefined}>
                <code>{tool.name}</code>
                <span className="context-num">{tokenCount(tool.tokens)}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
      {context.memoryFiles.length > 0 && (
        <details className="context-items">
          <summary>
            <span>Memory files</span>
            <span className="meta">{context.memoryFiles.length}</span>
          </summary>
          <ul>
            {context.memoryFiles.map((file) => (
              <li key={file.name} title={file.name}>
                <code>{shownPath(file.name, folder)}</code>
                <span className="context-num">{tokenCount(file.tokens)}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}
