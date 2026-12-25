// The session details panel, at the right of the conversation, as Claude
// Code's desktop app has it: where the session works, its MCP servers, and,
// once there is something to show, what it changed and what runs in the
// background. How full its context is shows under the prompt box
// (`ContextMeter`), and the goal above it (`GoalIndicator`), as Claude Code
// shows its own.
import { type ReactNode, useEffect, useMemo, useState } from 'react';
import type { GitInfo } from '../protocol/types.gen';
import { BackgroundCard, type Task } from './BackgroundTasks';
import { parseDiff, type TurnDiffs, turnDiff } from './diffs';
import { treeLabel, type WorkingTreeState } from './workingTree';
import { environmentRows, type EnvironmentRow } from './environment';
import { BranchIcon, FileIcon, FolderIcon } from './Icons';
import { McpCard } from './McpCard';
import { MenuButton } from './Menu';
import { PullRequests, useOpenedPullRequests } from './PullRequests';
import type { TranscriptState } from './transcript';

interface Props {
  sessionId: string;
  folder: string | null;
  /** Where the folder's repository stood when the session opened. */
  gitInfo: GitInfo | null;
  transcript: TranscriptState | null;
  diffs: TurnDiffs;
  /** The working tree's changes, when the folder is a repository. */
  working: WorkingTreeState;
  /** Open the Changes pane. */
  onChanges(): void;
  /** Open a running task where its work shows, or Background tasks for what finished. */
  onTask(task: Task | null): void;
  /** An archived session isn't open: nothing here acts on it. */
  archived?: boolean;
  /** Over the conversation, as Claude's panel is while the side panel is open. */
  floating?: boolean;
  /** The session folder's instruction file (`AGENTS.md`, say), or null. */
  instructionFile: string | null;
  /** Open the Instructions window. */
  onInstructions(): void;
  /** Open the MCP servers dialog at a server. */
  onMcpServer(name: string): void;
}

export function SessionDetails({
  sessionId,
  folder,
  gitInfo,
  transcript,
  diffs,
  working,
  onChanges,
  onTask,
  archived,
  floating,
  instructionFile,
  onInstructions,
  onMcpServer,
}: Props) {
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

  // The pull requests the session opened are in Changes too.
  const pullRequests = useOpenedPullRequests(sessionId, transcript);
  return (
    <aside className={floating ? 'details floating' : 'details'} data-testid="details" aria-label="Activity panel">
      <EnvironmentCard
        sessionId={sessionId}
        folder={folder}
        gitInfo={gitInfo}
        instructions={archived || !folder ? undefined : { file: instructionFile, onOpen: onInstructions }}
      />

      {!archived && <McpCard sessionId={sessionId} startup={transcript?.mcp} onOpen={onMcpServer} />}

      {(changed.length > 0 || pullRequests.length > 0) && (
        <section className="card" data-testid="changes-card">
          <h2>Changes</h2>
          {working.tree && changed.length > 0 && (
            <p className="meta card-note" data-testid="changes-base">
              {treeLabel(working.tree)}
            </p>
          )}
          <PullRequests urls={pullRequests} transcript={transcript} />
          {changed.length > 0 && (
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
      )}

      {!archived && <BackgroundCard sessionId={sessionId} onTask={onTask} />}
    </aside>
  );
}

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
  instructions,
}: {
  sessionId: string;
  folder: string | null;
  gitInfo: GitInfo | null;
  /** The Instructions row; absent for an archived session. */
  instructions?: { file: string | null; onOpen(): void };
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
  const rows = environmentRows({ folder, gitInfo, vault, mac: window.koda.platform === 'darwin' });
  return (
    <section className="card environment" data-testid="environment">
      <h2>Environment</h2>
      {rows.map((row) => (
        <FolderMenu key={row.key} row={row} sessionId={sessionId} className="env-row" onError={setError}>
          {row.key === 'branch' ? <BranchIcon /> : <FolderIcon />}
          <span className="path" title={row.title}>
            {row.name}
            {row.detail && <span className="meta"> · {row.detail}</span>}
          </span>
        </FolderMenu>
      ))}
      {instructions && (
        <button
          className="env-row"
          data-testid="env-instructions"
          title={instructions.file ?? 'This folder has no instruction file'}
          onClick={instructions.onOpen}
        >
          <FileIcon />
          <span className="path">Instructions</span>
          {instructions.file === null && <span className="env-side">Add</span>}
        </button>
      )}
      {error && <p className="problem">{error}</p>}
    </section>
  );
}

const ACTION_LABELS: Record<EnvironmentRow['actions'][number], (row: EnvironmentRow) => string> = {
  reveal: () => 'Show in Finder',
  copy: (row) => (row.key === 'branch' ? 'Copy branch name' : 'Copy path'),
  terminal: () => 'Open in terminal',
};

/** A folder or branch, and what can be done with it: in the Environment card, and the folder under the prompt box. */
export function FolderMenu({
  row,
  sessionId,
  className,
  up,
  onError,
  children,
}: {
  row: EnvironmentRow;
  sessionId: string;
  className?: string;
  up?: boolean;
  onError(message: string | null): void;
  children: ReactNode;
}) {
  const failed = (e: Error) => onError(e.message.replace(/^.*refused: /, ''));
  const act = (action: EnvironmentRow['actions'][number]) => {
    onError(null);
    if (action === 'copy') {
      void navigator.clipboard.writeText(row.copy).catch(failed);
      return;
    }
    const target = { sessionId, folder: row.folder };
    void (action === 'reveal' ? window.koda.revealFolder(target) : window.koda.openTerminal(target)).catch(failed);
  };
  return (
    <MenuButton
      label={row.menuLabel}
      className={className}
      up={up}
      entries={row.actions.map((action) => ({
        type: 'item' as const,
        id: action,
        label: ACTION_LABELS[action](row),
        onPick: () => act(action),
      }))}
    >
      {children}
    </MenuButton>
  );
}
