// The Changes pane, in the side panel, laid out as Claude Code's
// desktop app lays out a diff. It shows what the working tree changes
// against the closest commit a remote has ("origin/main → working tree", as
// Claude's pane is headed), the thread's commands' and sub-agents' edits
// included; its menu also lists each turn's own edits (the latest first).
// File by file, each with its counts; unchanged lines between the changes folded
// to a count; old and new line numbers; a bar at the left of each added or
// removed line. Hovering a line shows a "+" beside its number, which opens a
// comment; Enter adds it, and Cmd+Enter (or the button) sends them all to
// Koda as one message. At the header's right, as in Claude's: search, which
// finds text in the changes (Cmd+F), the file list (Shift+Cmd+Y), and a
// "⋯" menu with both, folding every file, word wrap and Refresh. The file
// list is a column of the changed files with their counts, new ones in
// green, the one in view marked; under it, what the pane can show (all
// changes, or a turn's own edits), where Claude's lists commits. A code
// review's Walk through in changes, as Claude's: each finding at its line,
// one at a time, with Fix this one and Dismiss. Comments not yet sent, and
// the one being typed, are the thread's: kept while another thread is on
// screen (`kept.ts`), gone when the tab closes.
import { useEffect, useMemo, useRef, useState } from 'react';
import { keptByThread } from './kept';
import { onPaneEnd } from './sidePanels';
import { storedByThread } from './stored';
import { call } from './bridge';
import type { Finding } from './codeReview';
import { type DiffFile, type DiffLine, type LineComment, parseDiff, reviewInput, type TurnDiffs, turnDiff } from './diffs';
import { type Entry, MenuButton } from './Menu';
import { settle, steerId } from './steers';
import { runningTurn, type TranscriptState } from './transcript';
import { findMatches, type Match, pieces } from './find';
import { ChevronDownIcon, ChevronRightIcon, ChevronUpIcon, CloseIcon, FileIcon, ListIcon, MoreIcon, SearchIcon } from './Icons';
import { type ChangesPrefs, loadChangesPrefs, saveChangesPrefs } from './prefs';
import { treeLabel, type WorkingTreeState } from './workingTree';
import { EmptyPane } from './EmptyPane';

interface Props {
  threadId: string;
  /** The thread's folder, which the changes' paths are relative to. */
  cwd: string | null;
  transcript: TranscriptState;
  diffs: TurnDiffs;
  /** The working tree's changes, when the thread's folder is a repository. */
  working: WorkingTreeState;
  /** A file to show, as a change clicked in the conversation names it (its path, absolute or not); `n` counts the clicks. */
  focus?: { path: string; n: number } | null;
  /** A code review being walked through, from its card. */
  walk?: Walk | null;
}

/** A code review's walk through the changes: its findings, the one in front, and what can be done with each. */
export interface Walk {
  findings: Finding[];
  dismissed: ReadonlySet<number>;
  /** The finding in front, by its index. */
  at: number;
  onStep(index: number): void;
  onFix(finding: Finding): void;
  onDismiss(finding: Finding): void;
  onClose(): void;
}

/** Where `finding` shows in `file`: after the last line in its range, or at the file's top (-1) when none is shown. */
export function findingLine(file: DiffFile, finding: Finding): number {
  if (finding.start === null || finding.end === null) return -1;
  let found = -1;
  file.lines.forEach((line, i) => {
    if (line.newLine !== null && line.newLine >= finding.start! && line.newLine <= finding.end!) found = i;
  });
  return found;
}

/** The file of `files` that `path` names: the same path, or one it ends in (an absolute path against the repository's). */
export function fileFor<F extends { path: string }>(files: readonly F[], path: string): F | undefined {
  return files.find((f) => f.path === path) ?? files.find((f) => path.endsWith(`/${f.path}`));
}

/** What the pane shows: the working tree, or one turn's edits. */
type Shown = { kind: 'tree' } | { kind: 'turn'; id: string };

type Draft = { key: string; at: Omit<LineComment, 'comment'>; text: string };

const NO_COMMENTS: LineComment[] = [];
const keptComments = keptByThread<LineComment[]>(NO_COMMENTS, storedByThread('koda.changes.comments', (comments) => comments));
const keptDraft = keptByThread<Draft | null>(null, storedByThread('koda.changes.comment', (draft) => draft));
/** Comments a running turn was given and may not have read: a stop gives them back. */
type SentComments = { id: string; turnId: string; comments: LineComment[] };
const NONE_SENT: SentComments[] = [];
const sentComments = keptByThread<SentComments[]>(NONE_SENT);
onPaneEnd('changes', {
  // Closing the tab lets its comments go; a thread that goes takes them (`kept.ts`).
  closed: (id) => {
    keptComments.drop(id);
    keptDraft.drop(id);
    sentComments.drop(id);
  },
  forgotten: () => {},
});

export function ReviewPanel({ threadId, cwd, transcript, diffs, working, focus, walk }: Props) {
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
  const [comments, setComments] = keptComments.use(threadId);
  const [draft, setDraft] = keptDraft.use(threadId);
  const [sent, setSent] = sentComments.use(threadId);
  // What the turn ended without comes back, as the prompt box's messages do.
  useEffect(() => {
    if (!sent.length) return;
    const { waiting, dropped } = settle(sent.map((s) => ({ ...s, text: '', comments: undefined })), transcript.turns);
    if (waiting.length === sent.length) return;
    const of = (some: ReadonlyArray<{ id: string }>) => sent.filter((s) => some.some((one) => one.id === s.id));
    setSent(waiting.length ? of(waiting) : NONE_SENT);
    const back = of(dropped).flatMap((s) => s.comments);
    if (back.length) setComments((now) => [...back, ...now]);
  }, [sent, transcript.turns]);
  const [error, setError] = useState<string | null>(null);
  // The files folded, by path; the file list; the search and its place.
  const [closed, setClosed] = useState<ReadonlySet<string>>(new Set());
  const [settings, setSettings] = useState<ChangesPrefs>(() => loadChangesPrefs(localStorage));
  const change = (next: Partial<ChangesPrefs>) =>
    setSettings((now) => {
      const merged = { ...now, ...next };
      saveChangesPrefs(localStorage, merged);
      return merged;
    });
  const listShown = settings.files;
  const [turnsOpen, setTurnsOpen] = useState(true);
  // The file at the top of the diff, marked in the list.
  const [inView, setInView] = useState<string | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState<string | null>(null);
  const [at, setAt] = useState(0);
  const body = useRef<HTMLDivElement>(null);
  const searchBox = useRef<HTMLInputElement>(null);
  const matches = useMemo(() => findMatches(files, query ?? ''), [files, query]);
  const current: Match | null = matches.length ? matches[Math.min(at, matches.length - 1)] : null;

  const unfold = (path: string) =>
    setClosed((now) => {
      if (!now.has(path)) return now;
      const next = new Set(now);
      next.delete(path);
      return next;
    });
  const toggle = (path: string) =>
    setClosed((now) => {
      const next = new Set(now);
      if (!next.delete(path)) next.add(path);
      return next;
    });
  /** Show `path` at the top of the diff, unfolded. */
  const goTo = (path: string) => {
    unfold(path);
    requestAnimationFrame(() =>
      body.current?.querySelector(`[data-path="${CSS.escape(path)}"]`)?.scrollIntoView({ block: 'start' }),
    );
  };
  // A change clicked in the conversation: its file, unfolded, at the top;
  // the whole working tree when the turn in front doesn't have it.
  const focused = useRef(0);
  useEffect(() => {
    if (!focus || focus.n === focused.current) return;
    const found = fileFor(files, focus.path);
    if (found) {
      focused.current = focus.n;
      goTo(found.path);
    } else if (picked?.kind === 'turn' && tree && fileFor(tree.files, focus.path)) {
      setPicked({ kind: 'tree' });
    }
    // `goTo` is this render's; `files` changing brings the file in.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [focus, files]);

  // The review's finding in front: its file unfolded, and the finding in view.
  const walkFinding = walk ? walk.findings.find((f) => f.index === walk.at) : undefined;
  const walkFile = walkFinding?.path ? fileFor(files, walkFinding.path) : undefined;
  useEffect(() => {
    if (!walkFinding || !walkFile) return;
    unfold(walkFile.path);
    requestAnimationFrame(() =>
      body.current?.querySelector(`[data-finding="${walkFinding.index}"]`)?.scrollIntoView({ block: 'center' }),
    );
    // `unfold` is this render's; the finding and its file are what matter.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [walkFinding, walkFile]);
  const walkStep = (by: number) => {
    if (!walk || !walk.findings.length) return;
    const i = walk.findings.findIndex((f) => f.index === walk.at);
    walk.onStep(walk.findings[(i + by + walk.findings.length) % walk.findings.length].index);
  };

  // The current match: its file unfolded, and the match in view.
  useEffect(() => {
    if (!current) return;
    unfold(current.path);
    requestAnimationFrame(() => body.current?.querySelector('mark.current')?.scrollIntoView({ block: 'center' }));
  }, [current]);
  const step = (by: number) => matches.length && setAt((i) => (Math.min(i, matches.length - 1) + by + matches.length) % matches.length);
  const openSearch = () => {
    setQuery((q) => q ?? '');
    requestAnimationFrame(() => searchBox.current?.select());
  };
  const closeSearch = () => {
    setQuery(null);
    setAt(0);
  };
  /** Which file is at the top of the diff's view. */
  const spy = () => {
    const box = body.current;
    if (!box) return;
    const top = box.getBoundingClientRect().top + 1;
    let found: string | null = null;
    for (const section of box.querySelectorAll<HTMLElement>('[data-path]')) {
      found = section.dataset.path ?? null;
      if (section.getBoundingClientRect().bottom > top) break;
    }
    setInView(found);
  };
  useEffect(spy, [files, closed]);

  // Cmd+F searches and Shift+Cmd+Y shows or hides the file list, in the
  // focused pane when threads are side by side.
  const hasFiles = files.length > 0;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.altKey) return;
      const key = e.key.toLowerCase();
      const find = key === 'f' && !e.shiftKey && hasFiles;
      const list = key === 'y' && e.shiftKey;
      if (!find && !list) return;
      // Behind another tab of the side panel: not this pane's keys.
      if (!root.current || root.current.offsetParent === null) return;
      // Cmd+F with the keyboard in the conversation finds there instead.
      if (find && root.current.ownerDocument.activeElement?.closest('.conversation-column')) return;
      const pane = root.current.closest('.pane');
      if (pane && !pane.classList.contains('focused') && document.querySelectorAll('.pane').length > 1) return;
      e.preventDefault();
      if (find) openSearch();
      else change({ files: !listShown });
    };
    // The window the pane is in: its own, popped out.
    const there = root.current?.ownerDocument.defaultView ?? window;
    there.addEventListener('keydown', onKey);
    return () => there.removeEventListener('keydown', onKey);
  });

  const sending = useRef(false);
  const send = async (all: LineComment[]) => {
    if (!all.length || sending.current) return;
    sending.current = true;
    // One added while they go stays.
    const went = () =>
      setComments((now) => {
        const left = now.filter((c) => !all.includes(c));
        return left.length ? left : NO_COMMENTS;
      });
    const input = reviewInput(all);
    const running = runningTurn(transcript);
    // The one being typed is one of them now: kept with them if they can't go.
    setComments(all);
    setDraft(null);
    setError(null);
    try {
      if (running) {
        try {
          const id = steerId(running.id);
          await call('turn/steer', { threadId, expectedTurnId: running.id, input, clientUserMessageId: id });
          setSent((now) => [...now, { id, turnId: running.id, comments: all }]);
          went();
          return;
        } catch {
          // The turn ended meanwhile: the comments start the next one.
        }
      }
      await call('turn/start', { threadId, input });
      went();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      sending.current = false;
    }
  };

  /** Keep the keyboard in the pane as the box or the button that had it goes, so Cmd+Enter is still the pane's. */
  const keepKeys = () => root.current?.focus({ preventScroll: true });

  /** The comments with the one being typed, if it says anything. */
  const withDraft = (): LineComment[] => (draft?.text.trim() ? [...comments, { ...draft.at, comment: draft.text }] : comments);

  // Cmd+Enter sends every comment, the one being typed included, as in
  // Claude's diff view: with the keyboard in this pane only, not in the
  // prompt box (whose Cmd+Enter queues or sends the prompt), a question
  // card, the terminal or another thread's pane. A click anywhere in the
  // pane puts the keyboard there, and adding a comment leaves it there.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.isComposing) return;
      const pane = root.current;
      if (!pane || !pane.contains(pane.ownerDocument.activeElement)) return;
      if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
        const all = withDraft();
        if (!all.length) return;
        e.preventDefault();
        void send(all);
      }
    };
    const there = root.current?.ownerDocument.defaultView ?? window;
    there.addEventListener('keydown', onKey);
    return () => there.removeEventListener('keydown', onKey);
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
  const more: Entry[] = [
    { type: 'item', id: 'files', label: 'Show files', hint: '⇧⌘Y', checked: listShown, toggle: true, onPick: () => change({ files: !listShown }) },
    { type: 'separator' },
    { type: 'item', id: 'find', label: 'Find in changes', hint: '⌘F', disabled: !hasFiles, onPick: openSearch },
    {
      type: 'item',
      id: 'collapse',
      label: 'Collapse all files',
      disabled: !hasFiles,
      onPick: () => setClosed(new Set(files.map((f) => f.path))),
    },
    { type: 'item', id: 'expand', label: 'Expand all files', disabled: !hasFiles, onPick: () => setClosed(new Set()) },
    { type: 'separator' },
    { type: 'item', id: 'wrap', label: 'Word wrap', checked: settings.wrap, toggle: true, onPick: () => change({ wrap: !settings.wrap }) },
    ...(tree ? [{ type: 'separator' } as Entry, { type: 'item', id: 'refresh', label: 'Refresh', onPick: working.refresh } as Entry] : []),
  ];

  return (
    <div className={settings.wrap ? 'review' : 'review no-wrap'} data-testid="review" ref={root} tabIndex={-1}>
      {heading && (
        <header>
          <MenuButton label="Changes to show" entries={views}>
            <span data-testid="review-heading">{heading}</span>
            <span className="caret" aria-hidden>
              <ChevronDownIcon size={14} />
            </span>
          </MenuButton>
          <span className="spacer" />
          {hasFiles && (
            <button
              className="icon-button"
              aria-label="Find in changes"
              title="Find in changes (⌘F)"
              aria-pressed={query !== null}
              onClick={() => (query === null ? openSearch() : closeSearch())}
            >
              <SearchIcon />
            </button>
          )}
          <button
            className="icon-button"
            aria-label="Show files"
            title="Show files (⇧⌘Y)"
            aria-pressed={listShown}
            onClick={() => change({ files: !listShown })}
          >
            <ListIcon />
          </button>
          <MenuButton label="Changes settings" entries={more} right className="icon-button">
            <MoreIcon />
          </MenuButton>
        </header>
      )}
      {heading && query !== null && (
        <div className="review-search">
          <SearchIcon />
          <input
            ref={searchBox}
            autoFocus
            aria-label="Find in changes"
            placeholder="Find in changes"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setAt(0);
            }}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                e.preventDefault();
                step(e.shiftKey ? -1 : 1);
              }
              if (e.key === 'Escape') {
                e.preventDefault();
                closeSearch();
              }
            }}
          />
          <span className="meta" data-testid="search-count">
            {!query ? '' : matches.length ? `${Math.min(at, matches.length - 1) + 1} of ${matches.length}` : 'No results'}
          </span>
          <button className="icon-button" aria-label="Previous match" disabled={!matches.length} onClick={() => step(-1)}>
            <ChevronUpIcon size={16} />
          </button>
          <button className="icon-button" aria-label="Next match" disabled={!matches.length} onClick={() => step(1)}>
            <ChevronDownIcon size={16} />
          </button>
          <button className="icon-button" aria-label="Close search" onClick={closeSearch}>
            <CloseIcon />
          </button>
        </div>
      )}
      {!turn && tree && tree.files.length === 0 && !tree.leftOut && (
        <EmptyPane title="No changes to show">Nothing differs from {tree.baseRef ?? 'the last commit'}.</EmptyPane>
      )}
      {!heading && (
        <EmptyPane title={cwd && working.error ? working.error : 'No changes to show'}>
          Outside a git repository, only Koda's own edits show here, by turn.
        </EmptyPane>
      )}
      {walk && (
        <div className="review-walk" data-testid="review-walk">
          <span>
            Finding {walk.findings.findIndex((f) => f.index === walk.at) + 1} of {walk.findings.length}
            {walkFinding && !walkFile && (
              <span className="meta">
                {' '}
                · not in these changes{walkFinding.path ? `: ${walkFinding.path}:${walkFinding.start}` : ''}
              </span>
            )}
          </span>
          <span className="spacer" />
          <button className="icon-button" aria-label="Previous finding" onClick={() => walkStep(-1)}>
            <ChevronUpIcon size={16} />
          </button>
          <button className="icon-button" aria-label="Next finding" onClick={() => walkStep(1)}>
            <ChevronDownIcon size={16} />
          </button>
          <button className="icon-button" aria-label="End the walk through" onClick={walk.onClose}>
            <CloseIcon />
          </button>
        </div>
      )}
      {walk && walkFinding && !walkFile && (
        <div className="review-finding-away">
          <FindingRow finding={walkFinding} walk={walk} />
        </div>
      )}
      <div className="review-body">
        <div className="review-files" ref={body} onScroll={spy}>
          {files.map((file) => (
            <FileDiff
              key={file.path}
              file={file}
              open={!closed.has(file.path)}
              onToggle={() => toggle(file.path)}
              query={query ?? ''}
              current={current?.path === file.path ? current : null}
              comments={comments.filter((c) => c.path === file.path)}
              walk={walk ?? null}
              draft={draft}
              onLine={(key, at) => setDraft({ key, at, text: '' })}
              onDraft={(text) => setDraft((d) => (d ? { ...d, text } : d))}
              onCancel={() => {
                setDraft(null);
                keepKeys();
              }}
              onAdd={() => {
                setComments(withDraft());
                setDraft(null);
                keepKeys();
              }}
              onRemove={(c) => {
                setComments(comments.filter((x) => x !== c));
                keepKeys();
              }}
            />
          ))}
          {!turn && !!tree?.leftOut && (
            <p className="meta" data-testid="left-out">
              {tree.leftOut === 1 ? '1 more new file isn’t shown.' : `${tree.leftOut.toLocaleString('en-US')} more new files aren’t shown.`} Files
              listed in .gitignore are left out of Changes.
            </p>
          )}
        </div>
        {heading && listShown && (
          <nav className="review-list" aria-label="Changed files">
            {files.map((file) => {
              const slash = file.path.lastIndexOf('/');
              return (
                <button
                  key={file.path}
                  title={file.path}
                  aria-current={file.path === inView ? 'true' : undefined}
                  onClick={() => goTo(file.path)}
                >
                  <FileIcon size={14} />
                  <Middle className={`review-list-name ${file.status}`} text={file.path.slice(slash + 1)} tail={9} />
                  {slash > 0 && <Middle className="meta review-list-folder" text={file.path.slice(0, slash)} tail={4} />}
                  <span className="review-list-counts">
                    {file.added > 0 && <span className="diff-add">+{file.added}</span>}
                    {file.removed > 0 && <span className="diff-del">−{file.removed}</span>}
                  </span>
                </button>
              );
            })}
            {views.length > 1 && (
              <section className="review-turns">
                <button className="review-turns-head" aria-expanded={turnsOpen} onClick={() => setTurnsOpen(!turnsOpen)}>
                  {turnsOpen ? <ChevronDownIcon size={14} /> : <ChevronRightIcon size={14} />}
                  <span>Turns</span>
                  <span className="spacer" />
                  <span className="meta">{changed.length}</span>
                </button>
                {turnsOpen &&
                  (tree ? [{ id: 'tree', label: 'All changes', detail: treeLabel(tree), on: !turn, pick: { kind: 'tree' } as Shown }] : [])
                    .concat(
                      changed.map((t) => ({
                        id: t.turn.id,
                        label: promptOf(t.turn) || `Turn ${t.index}`,
                        detail: `Turn ${t.index}${t === changed[0] ? ' · latest' : ''}`,
                        on: t === turn,
                        pick: { kind: 'turn', id: t.turn.id } as Shown,
                      })),
                    )
                    .map((row) => (
                      <button
                        key={row.id}
                        className="review-turn"
                        aria-pressed={row.on}
                        title={row.label}
                        onClick={() => setPicked(row.pick)}
                      >
                        <span className="review-turn-label">{row.label}</span>
                        <span className="meta">{row.detail}</span>
                      </button>
                    ))}
              </section>
            )}
          </nav>
        )}
      </div>
      {comments.length > 0 && (
        <footer>
          <button className="primary" onClick={() => void send(comments)}>
            Send {comments.length} comment{comments.length === 1 ? '' : 's'}
            <span className="key-hint"> ⌘↵</span>
          </button>
          <button onClick={() => setComments(NO_COMMENTS)}>Discard</button>
          {error && <span className="problem">{error}</span>}
        </footer>
      )}
    </div>
  );
}

/**
 * Text cut in the middle when it doesn't fit, as Claude's file list cuts a
 * name ("Koda - Con… 2026).md"): its last `tail` characters always show.
 */
function Middle({ text, tail, className }: { text: string; tail: number; className: string }) {
  if (text.length <= tail + 3) return <span className={`middle ${className}`}>{text}</span>;
  return (
    <span className={`middle ${className}`}>
      <span className="middle-head">{text.slice(0, -tail)}</span>
      <span className="middle-tail">{text.slice(-tail)}</span>
    </span>
  );
}

/** A turn's prompt, its first line: what the turn was asked. */
function promptOf(turn: TranscriptState['turns'][number]): string {
  for (const item of turn.items) {
    if (item.type !== 'userMessage') continue;
    const text = item.content.flatMap((part) => (part.type === 'text' ? [part.text] : [])).join(' ');
    return text.trim().split('\n')[0];
  }
  return '';
}

interface FileProps {
  file: DiffFile;
  open: boolean;
  onToggle(): void;
  /** The search, highlighted in the lines; empty when there is none. */
  query: string;
  /** The current match, when it is in this file. */
  current: Match | null;
  comments: LineComment[];
  draft: Draft | null;
  onLine(key: string, at: Omit<LineComment, 'comment'>): void;
  onDraft(text: string): void;
  onCancel(): void;
  onAdd(): void;
  onRemove(comment: LineComment): void;
  /** A code review being walked through: its findings in this file show at their lines. */
  walk: Walk | null;
}

/** A finding at its line: what it says, with Fix this one and Dismiss, as Claude Code's walk through has them. */
function FindingRow({ finding, walk }: { finding: Finding; walk: Walk }) {
  const dismissed = walk.dismissed.has(finding.index);
  const lines = finding.start === null ? '' : finding.start === finding.end ? `Line ${finding.start}` : `Lines ${finding.start}–${finding.end}`;
  return (
    <div
      className={`review-finding${finding.index === walk.at ? ' current' : ''}${dismissed ? ' dismissed' : ''}`}
      data-testid="review-finding-at-line"
      data-finding={finding.index}
    >
      <div>
        <strong>{finding.title}</strong>
        {lines && <span className="meta"> · {lines}</span>}
        {dismissed && <span className="meta"> · Dismissed</span>}
      </div>
      {finding.body && <div className="review-finding-body">{finding.body}</div>}
      {!dismissed && (
        <div className="actions">
          <button className="primary" onClick={() => walk.onFix(finding)}>
            Fix this one
          </button>
          <button onClick={() => walk.onDismiss(finding)}>Dismiss</button>
        </div>
      )}
    </div>
  );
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

function FileDiff({ file, open, onToggle, query, current, comments, draft, onLine, onDraft, onCancel, onAdd, onRemove, walk }: FileProps) {
  const slash = file.path.lastIndexOf('/');
  // The review's findings in this file, each at the line it shows after.
  const findings = walk ? walk.findings.filter((f) => f.path && fileFor([file], f.path)) : [];
  const findingRows = (at: number) =>
    walk
      ? findings
          .filter((f) => findingLine(file, f) === at)
          .map((f) => (
            <tr key={`finding-${f.index}`} className="review-finding-line">
              <td colSpan={3}>
                <FindingRow finding={f} walk={walk} />
              </td>
            </tr>
          ))
      : [];
  return (
    <section className="review-file" data-testid="review-file" data-path={file.path}>
      <button className="review-path" aria-expanded={open} onClick={onToggle}>
        <span className="chevron" aria-hidden>
          {open ? <ChevronDownIcon size={14} /> : <ChevronRightIcon size={14} />}
        </span>
        <FileIcon size={14} />
        <span className={`review-name ${file.status}`}>
          {file.path.slice(slash + 1)}
          {slash > 0 && <span className="meta"> {file.path.slice(0, slash)}</span>}
        </span>
        <span className="diff-add">+{file.added}</span>
        <span className="diff-del">−{file.removed}</span>
      </button>
      {open && (
        <table className="review-lines">
          <tbody>
            {findingRows(-1)}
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
                  <td className="code">
                    {query
                      ? pieces(line.text, query).map((piece) =>
                          piece.match ? (
                            <mark
                              key={piece.start}
                              className={current?.line === i && current.start === piece.start ? 'current' : undefined}
                            >
                              {piece.text}
                            </mark>
                          ) : (
                            piece.text
                          ),
                        )
                      : line.text}
                  </td>
                </tr>,
                ...findingRows(i),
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
