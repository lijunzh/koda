// The session details panel, at the right of the conversation, as Claude
// Code's desktop app has it: cards for where the session works, how full its
// context is, what it changed and what runs in the background. MCP servers
// are in the `/mcp` dialog (`McpDialog`), as in Claude Code's app. The goal shows above the prompt box (`GoalIndicator`), as Claude
// Code shows its own. It replaces the bar that sat above the conversation.
import { type ReactNode, useEffect, useMemo, useState } from 'react';
import type { ContextBreakdown, GitInfo } from '../protocol/types.gen';
import { call } from './bridge';
import { autoCompactChoices, contextRows, lastCompactedAt, shownPath, tokenCount, untilAutoCompact, updatedAgo, usedPercent } from './context';
import type { ControlsState } from './controls';
import { parseDiff, type TurnDiffs, turnDiff } from './diffs';
import { treeLabel, type WorkingTreeState } from './workingTree';
import { environmentRows, type EnvironmentRow } from './environment';
import { BranchIcon, ChevronDownIcon, FolderIcon } from './Icons';
import { type Entry, MenuButton } from './Menu';
import { Background } from './SessionExtras';
import { folderName } from './sessions';
import type { TranscriptState } from './transcript';

interface Props {
  sessionId: string;
  folder: string | null;
  /** Where the folder's repository stood when the session opened. */
  gitInfo: GitInfo | null;
  controls: ControlsState;
  transcript: TranscriptState | null;
  diffs: TurnDiffs;
  /** The working tree's changes, when the folder is a repository. */
  working: WorkingTreeState;
  /** Open the Changes pane. */
  onChanges(): void;
  /** An archived session isn't open: nothing here acts on it. */
  archived?: boolean;
  /** Over the conversation, as Claude's panel is while the side panel is open. */
  floating?: boolean;
  /** The session folder's instruction file (`AGENTS.md`, say), if it has one. */
  instructionFile?: string | null;
  /** Open the instruction file, ask the model to draft one, or open Koda's notes. */
  onInstructions?(file: string): void;
  onDraftInstructions?(): void;
  onMemory?(): void;
}

export function SessionDetails({
  sessionId,
  folder,
  gitInfo,
  controls,
  transcript,
  diffs,
  working,
  onChanges,
  archived,
  floating,
  instructionFile,
  onInstructions,
  onDraftInstructions,
  onMemory,
}: Props) {
  const [error, setError] = useState<string | null>(null);

  // The working tree's changed files, as Claude's card lists them; outside a
  // repository, the files of the latest turn that changed something.
  const changed = useMemo(() => {
    if (working.tree) return working.tree.files;
    const turns = transcript?.turns ?? [];
    for (let i = turns.length - 1; i >= 0; i--) {
      const diff = turnDiff(turns[i], diffs, folder);
      if (diff.trim()) return parseDiff(diff);
    }
    return [];
  }, [working.tree, transcript, diffs, folder]);

  // What fills the window, read again after each model call (its count
  // comes with the token usage), a change of model and a compaction.
  const [context, setContext] = useState<{ breakdown: ContextBreakdown; at: number } | null>(null);
  // Where sessions compact (config.toml's `model_auto_compact_token_limit`):
  // undefined until read, null for Koda's own. A change reads the card again.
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
    if (archived) return;
    let live = true;
    call('session/context/read', { sessionId }).then(
      (answer) => live && setContext({ breakdown: answer.context, at: Date.now() }),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [sessionId, archived, controls.tokens, controls.settings, limitSet]);

  const used = controls.contextLeft === null ? null : 100 - controls.contextLeft;
  return (
    <aside className={floating ? 'details floating' : 'details'} data-testid="details" aria-label="Activity panel">
      <EnvironmentCard sessionId={sessionId} folder={folder} gitInfo={gitInfo}>
        {!archived && onMemory && (
          <div className="env-links" data-testid="env-memory">
            {instructionFile ? (
              <button className="env-row" title={`Open ${instructionFile} in Files`} onClick={() => onInstructions?.(instructionFile)}>
                Instructions <span className="meta">· {instructionFile}</span>
              </button>
            ) : (
              <p className="env-row">
                Instructions <span className="meta">· none</span>{' '}
                <button className="link" onClick={onDraftInstructions}>
                  Draft for me
                </button>
              </p>
            )}
            <button className="env-row" title="View and edit Koda's notes" onClick={onMemory}>
              Memory <span className="meta">· Koda's notes</span>
            </button>
          </div>
        )}
      </EnvironmentCard>

      <section className="card">
        <h2>Context</h2>
        {context ? (
          <ContextCard
            context={context.breakdown}
            readAt={context.at}
            folder={folder}
            limit={limit}
            onLimit={archived ? null : pickLimit}
          />
        ) : used === null ? (
          <p className="meta">Known after the first reply.</p>
        ) : (
          <>
            <p className="card-row between">
              <span data-testid="context-left">{used}% used</span>
              {controls.tokens !== null && controls.window !== null && (
                <span className="meta">
                  {tokenCount(controls.tokens)} / {tokenCount(controls.window)}
                </span>
              )}
            </p>
            <div className="meter" role="img" aria-label={`${used}% of the context window used`}>
              <span style={{ width: `${used}%` }} />
            </div>
          </>
        )}
        {/* Claude's: what is left before the automatic compaction, beside
            Compact session, and when the session last compacted. */}
        <CompactRow
          until={untilAutoCompact(context?.breakdown ?? null, controls.tokens, controls.window)}
          compactedAt={transcript ? lastCompactedAt(transcript.turns) : null}
          onCompact={
            archived
              ? null
              : () => void call('session/compact/start', { sessionId }).then(() => setError(null), (e: Error) => setError(e.message))
          }
        />
        {error && <p className="problem">{error}</p>}
      </section>

      <section className="card">
        <h2>Changes</h2>
        {working.tree && (
          <p className="meta card-note" data-testid="changes-base">
            {treeLabel(working.tree)}
          </p>
        )}
        {changed.length === 0 ? (
          <p className="meta">{working.tree ? 'No changes.' : 'No file changes yet.'}</p>
        ) : (
          <ul className="card-list">
            {changed.map((file) => (
              <li key={file.path}>
                <button className="card-file" onClick={onChanges} title="Open in Changes">
                  <code>{file.path}</code>
                  <span>
                    <span className="diff-add">+{file.added}</span> <span className="diff-del">−{file.removed}</span>
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>

      {!archived && (
        <section className="card background-card">
          <h2>Background</h2>
          <Background sessionId={sessionId} />
        </section>
      )}

    </aside>
  );
}

/** The Context card's body, as Claude Code's: how much is used, a bar, a row per category, then the MCP tools and memory files. */
/**
 * Where the session works, as Claude Code's Environment card shows it: its
 * folder, the branch, and the notes vault when one is set. Each row opens a
 * menu: Show in Finder, Copy path or branch name, Open in terminal. The
 * model isn't here: it shows under the prompt box.
 */
function EnvironmentCard({
  sessionId,
  folder,
  gitInfo,
  children,
}: {
  sessionId: string;
  folder: string | null;
  gitInfo: GitInfo | null;
  /** Instructions and Memory, as Claude Code's card shows them. */
  children?: ReactNode;
}) {
  const [vault, setVault] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    window.koda.notesVault().then(
      (found) => live && setVault(found),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [sessionId]);
  const failed = (e: Error) => setError(e.message.replace(/^.*refused: /, ''));
  const rows = environmentRows({ folder, gitInfo, vault, mac: window.koda.platform === 'darwin' });
  const act = (row: EnvironmentRow, action: EnvironmentRow['actions'][number]) => {
    setError(null);
    if (action === 'copy') {
      void navigator.clipboard.writeText(row.copy).catch(failed);
    } else if (row.folder) {
      const target = { sessionId, folder: row.folder };
      const done = action === 'reveal' ? window.koda.revealFolder(target) : window.koda.openTerminal(target);
      void done.catch(failed);
    }
  };
  return (
    <section className="card environment" data-testid="environment">
      <h2>Environment</h2>
      {rows.map((row) => (
        <MenuButton
          key={row.key}
          label={row.menuLabel}
          className="env-row"
          entries={row.actions.map((action) => ({
            type: 'item' as const,
            id: action,
            label: ACTION_LABELS[action](row),
            onPick: () => act(row, action),
          }))}
        >
          {row.key === 'branch' ? <BranchIcon /> : <FolderIcon />}
          <span className="path" title={row.title}>
            {row.name}
            {row.detail && <span className="meta"> · {row.detail}</span>}
          </span>
        </MenuButton>
      ))}
      {children}
      {error && <p className="problem">{error}</p>}
    </section>
  );
}

const ACTION_LABELS: Record<EnvironmentRow['actions'][number], (row: EnvironmentRow) => string> = {
  reveal: () => 'Show in Finder',
  copy: (row) => (row.key === 'branch' ? 'Copy branch name' : 'Copy path'),
  terminal: () => 'Open in terminal',
};

/** "370K until auto-compact" and Compact session; then "Compacted 4 hours ago". */
function CompactRow({ until, compactedAt, onCompact }: { until: number | null; compactedAt: number | null; onCompact: (() => void) | null }) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 30_000);
    return () => clearInterval(tick);
  }, []);
  if (until === null && !onCompact && compactedAt === null) return null;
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
        {onCompact && (
          <button title="Summarize the conversation so far, to free context" onClick={onCompact}>
            Compact session
          </button>
        )}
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

function ContextCard({
  context,
  readAt,
  folder,
  limit,
  onLimit,
}: {
  context: ContextBreakdown;
  readAt: number;
  folder: string | null;
  limit?: number | null;
  onLimit?: ((limit: number | null) => void) | null;
}) {
  // "Last updated", kept current while the card shows.
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 30_000);
    return () => clearInterval(tick);
  }, []);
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
      {onLimit && limit !== undefined && <AutoCompactRow context={context} limit={limit} onLimit={onLimit} />}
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
      <p className="meta context-note" data-testid="context-updated">
        Last updated {updatedAgo(now - readAt)}. Refreshes after each model call.
      </p>
    </div>
  );
}
