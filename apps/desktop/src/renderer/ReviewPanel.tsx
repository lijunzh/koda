// The Changes pane, in the side panel, laid out as Claude Code's
// desktop app lays out a diff. It shows what the working tree changes
// against the closest commit a remote has ("origin/main → working tree", as
// Claude's pane is headed), the session's commands' and sub-agents' edits
// included; its menu also lists each turn's own edits (the latest first).
// File by file, each with its counts; unchanged lines between the changes folded
// to a count; old and new line numbers; a bar at the left of each added or
// removed line. Hovering a line shows a "+" beside its number, which opens a
// comment; Enter adds it, and Cmd+Enter (or the button) sends them all to
// Koda as one message.
import { useEffect, useMemo, useState } from 'react';
import { call } from './bridge';
import { type DiffFile, type DiffLine, type LineComment, parseDiff, reviewMessage, type TurnDiffs, turnDiff } from './diffs';
import { type Entry, MenuButton } from './Menu';
import { runningTurn, type TranscriptState } from './transcript';
import { ChevronDownIcon, ChevronRightIcon } from './Icons';
import { treeLabel, type WorkingTreeState } from './workingTree';

interface Props {
  sessionId: string;
  /** The session's folder, which the changes' paths are relative to. */
  cwd: string | null;
  transcript: TranscriptState;
  diffs: TurnDiffs;
  /** The working tree's changes, when the session's folder is a repository. */
  working: WorkingTreeState;
}

/** What the pane shows: the working tree, or one turn's edits. */
type Shown = { kind: 'tree' } | { kind: 'turn'; id: string };

type Draft = { key: string; at: Omit<LineComment, 'comment'>; text: string };

export function ReviewPanel({ sessionId, cwd, transcript, diffs, working }: Props) {
  // The turns that changed something, the latest first.
  const changed = useMemo(
    () =>
      transcript.turns
        .map((turn, i) => ({ turn, index: i + 1, diff: turnDiff(turn, diffs, cwd) }))
        .filter((t) => t.diff.trim())
        .reverse(),
    [transcript, diffs, cwd],
  );
  // The working tree by default, as Claude's pane opens; a turn when picked.
  const [picked, setPicked] = useState<Shown | null>(null);
  const tree = working.tree;
  const turn =
    picked?.kind === 'turn' ? (changed.find((t) => t.turn.id === picked.id) ?? changed[0]) : tree ? undefined : changed[0];
  const turnFiles = useMemo(() => (turn ? parseDiff(turn.diff) : []), [turn]);
  const files = turn ? turnFiles : (tree?.files ?? []);
  const [comments, setComments] = useState<LineComment[]>([]);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [error, setError] = useState<string | null>(null);

  const send = async (all: LineComment[]) => {
    if (!all.length) return;
    const input = [{ type: 'text' as const, text: reviewMessage(all) }];
    const running = runningTurn(transcript);
    try {
      if (running) {
        try {
          await call('turn/steer', { sessionId, expectedTurnId: running.id, input });
          setComments([]);
          return;
        } catch {
          // The turn ended meanwhile: the comments start the next one.
        }
      }
      await call('turn/start', { sessionId, input });
      setComments([]);
      setError(null);
    } catch (e) {
      setError((e as Error).message);
    }
  };

  /** The comments with the one being typed, if it says anything. */
  const withDraft = (): LineComment[] => (draft?.text.trim() ? [...comments, { ...draft.at, comment: draft.text }] : comments);

  // Cmd+Enter sends every comment, the one being typed included.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
        const all = withDraft();
        if (!all.length) return;
        e.preventDefault();
        setDraft(null);
        void send(all);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  const views: Entry[] = [
    ...(tree
      ? [
          {
            type: 'item',
            id: 'tree',
            label: 'All changes',
            detail: treeLabel(tree),
            description: "Everything in the working tree, commands' edits included",
            checked: !turn,
            onPick: () => setPicked({ kind: 'tree' }),
          } as Entry,
          ...(changed.length ? [{ type: 'heading', label: "Koda's edits, by turn" } as Entry] : []),
        ]
      : []),
    ...changed.map(
      (t): Entry => ({
        type: 'item',
        id: t.turn.id,
        label: `Turn ${t.index}`,
        detail: t === changed[0] ? 'latest' : undefined,
        checked: t === turn,
        onPick: () => setPicked({ kind: 'turn', id: t.turn.id }),
      }),
    ),
  ];
  const heading = turn ? `Turn ${turn.index}` : tree ? treeLabel(tree) : null;

  return (
    <div className="review" data-testid="review">
      {heading && (
        <header>
          <MenuButton label="Changes to show" entries={views}>
            <span data-testid="review-heading">{heading}</span>
            <span className="caret" aria-hidden>
              <ChevronDownIcon size={14} />
            </span>
          </MenuButton>
        </header>
      )}
      {!turn && tree && tree.files.length === 0 && (
        <p className="review-empty">No changes against {tree.baseRef ?? 'the last commit'}.</p>
      )}
      {!heading && (
        <p className="review-empty">
          {cwd && working.error ? working.error : 'No changes to show.'} Outside a git repository, only Koda's own edits show
          here, by turn.
        </p>
      )}
      <div className="review-files">
        {files.map((file) => (
          <FileDiff
            key={file.path}
            file={file}
            comments={comments.filter((c) => c.path === file.path)}
            draft={draft}
            onLine={(key, at) => setDraft({ key, at, text: '' })}
            onDraft={(text) => setDraft((d) => (d ? { ...d, text } : d))}
            onCancel={() => setDraft(null)}
            onAdd={() => {
              setComments(withDraft());
              setDraft(null);
            }}
            onRemove={(c) => setComments(comments.filter((x) => x !== c))}
          />
        ))}
      </div>
      {comments.length > 0 && (
        <footer>
          <button className="primary" onClick={() => void send(comments)}>
            Send {comments.length} comment{comments.length === 1 ? '' : 's'}
            <span className="key-hint"> ⌘↵</span>
          </button>
          <button onClick={() => setComments([])}>Discard</button>
          {error && <span className="problem">{error}</span>}
        </footer>
      )}
    </div>
  );
}

interface FileProps {
  file: DiffFile;
  comments: LineComment[];
  draft: Draft | null;
  onLine(key: string, at: Omit<LineComment, 'comment'>): void;
  onDraft(text: string): void;
  onCancel(): void;
  onAdd(): void;
  onRemove(comment: LineComment): void;
}

/** How many unchanged lines a hunk header stands for: those since the hunk before, or the file's start. */
function skipped(lines: DiffLine[], at: number): number | null {
  const header = /^@@ -(\d+)/.exec(lines[at].text);
  if (!header) return null;
  const start = Number(header[1]);
  let before = 0;
  for (let i = at - 1; i >= 0; i--) {
    const old = lines[i].oldLine;
    if (old !== null) {
      before = old;
      break;
    }
  }
  return Math.max(0, start - before - 1);
}

function FileDiff({ file, comments, draft, onLine, onDraft, onCancel, onAdd, onRemove }: FileProps) {
  const [open, setOpen] = useState(true);
  const slash = file.path.lastIndexOf('/');
  return (
    <section className="review-file" data-testid="review-file">
      <button className="review-path" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span className="chevron" aria-hidden>
          {open ? <ChevronDownIcon size={14} /> : <ChevronRightIcon size={14} />}
        </span>
        <span className="review-name">
          {file.path.slice(slash + 1)}
          {slash > 0 && <span className="meta"> {file.path.slice(0, slash)}</span>}
        </span>
        <span className="diff-add">+{file.added}</span>
        <span className="diff-del">−{file.removed}</span>
      </button>
      {open && (
        <table className="review-lines">
          <tbody>
            {file.lines.map((line, i) => {
              const key = `${file.path}:${i}`;
              if (line.kind === 'hunk') {
                const n = skipped(file.lines, i);
                return (
                  <tr key={key} className="review-skip">
                    <td colSpan={3}>{n ? `${n} unmodified line${n === 1 ? '' : 's'}` : ' '}</td>
                  </tr>
                );
              }
              const number = line.newLine ?? line.oldLine ?? 0;
              const side = line.newLine !== null ? 'new' : 'old';
              const here = comments.filter((c) => c.line === number && c.side === side);
              return [
                <tr key={key} className={`review-line ${line.kind}`}>
                  <td className="num">
                    <button
                      className="comment-add"
                      aria-label={`Comment on line ${number}`}
                      title="Comment on this line"
                      onClick={() => onLine(key, { path: file.path, line: number, side, text: line.text })}
                    >
                      +
                    </button>
                    {line.oldLine ?? ''}
                  </td>
                  <td className="num">{line.newLine ?? ''}</td>
                  <td className="code">{line.text}</td>
                </tr>,
                ...here.map((c, j) => (
                  <tr key={`${key}-c${j}`} className="review-comment" data-testid="review-comment">
                    <td colSpan={3}>
                      <span className="comment-text">{c.comment}</span>
                      <button onClick={() => onRemove(c)}>Remove</button>
                    </td>
                  </tr>
                )),
                draft?.key === key ? (
                  <tr key={`${key}-draft`} className="review-draft">
                    <td colSpan={3}>
                      <textarea
                        autoFocus
                        rows={2}
                        aria-label="Comment"
                        placeholder="Comment on this line. Enter adds it; ⌘↵ sends every comment."
                        value={draft.text}
                        onChange={(e) => onDraft(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter' && !e.shiftKey && !e.metaKey && !e.ctrlKey && !e.nativeEvent.isComposing) {
                            e.preventDefault();
                            onAdd();
                          }
                          if (e.key === 'Escape') onCancel();
                        }}
                      />
                      <div className="actions">
                        <button className="primary" onClick={onAdd} disabled={!draft.text.trim()}>
                          Add comment
                        </button>
                        <button onClick={onCancel}>Cancel</button>
                      </div>
                    </td>
                  </tr>
                ) : null,
              ];
            })}
          </tbody>
        </table>
      )}
    </section>
  );
}
