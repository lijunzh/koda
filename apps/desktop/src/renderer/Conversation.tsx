// The open thread's conversation, in rows (`transcript.ts`), in Claude
// Code's desktop views. A click opens or closes a folded row: a row of
// lookups, or a command's longer output. A thread opened from a search
// result shows the item that matched. A file a row of work changed shows
// its counts, which open it in the side panel's Changes, as Claude Code's
// "created side-chat.ts +61" does.
import { createContext, Fragment, memo, type ReactNode, useContext, useLayoutEffect, useRef, useState } from 'react';
import type { Place } from './App';
import { Thumbnail } from './Attachments';
import type { MacAppReading } from '../protocol/types.gen';
import { ClockIcon, FileIcon, ImageIcon } from './Icons';
import { MacAppIcon } from './MacAppIcon';
import { readingLines } from './requests';
import { useOpenJob } from './jobs';
import { JobCard } from './JobCard';
import { Received, Sent } from './ThreadMessage';
import { ReplyComments } from './CommentLayer';
import { quotesIn, shownQuote } from './comments';
import { ConversationFind } from './ConversationFind';
import { CopyButton, DiffText, Markdown } from './Markdown';
import { byFile, parseReview, shownPath } from './codeReview';
import { firstNewRow } from './seen';
import {
  diffCounts,
  type FileEdit,
  type Row,
  shownOutput,
  type TranscriptState,
  turnRows,
  type View,
  movedAfter,
  workedFor,
} from './transcript';

/** Open Changes at a file (or at all of them, with `null`); absent where there is no Changes to open. */
export const ShowChange = createContext<((path: string | null) => void) | null>(null);

/** What a Code review card can do, from the thread: absent where it can do nothing (an archived thread). */
export interface ReviewActions {
  /** The thread's folder, which the findings' paths are shown relative to. */
  cwd: string | null;
  /** The findings of review `itemId` the user dismissed. */
  dismissed(itemId: string): ReadonlySet<number>;
  /** Open Changes and step through the review's findings. */
  walk(itemId: string, text: string): void;
  /** Ask Koda to fix the findings still open. */
  apply(itemId: string, text: string): void;
}

export const CodeReview = createContext<ReviewActions | null>(null);

/**
 * A finished review, as Claude Code's Code review card: the reviewer's
 * verdict, its findings grouped by file, and Walk through in changes and
 * Apply fixes.
 */
function ReviewCard({ row }: { row: Extract<Row, { kind: 'review' }> }) {
  const actions = useContext(CodeReview);
  const review = parseReview(row.text);
  const dismissed = actions?.dismissed(row.key) ?? new Set<number>();
  const open = review.findings.filter((f) => !dismissed.has(f.index));
  return (
    <div className="row review-card" data-testid="review-card" data-item={row.key}>
      <div className="review-card-head">
        <strong>Code review</strong>
        {row.hint && <span className="meta"> · {row.hint}</span>}
      </div>
      {review.explanation && <Markdown text={review.explanation} />}
      {review.findings.length === 0 ? (
        <p className="meta">No findings.</p>
      ) : (
        byFile(review.findings).map((group) => (
          <section key={group.path ?? ''} className="review-card-file">
            <div className="review-card-path">
              <FileIcon size={14} />
              <code>{group.path ? shownPath(group.path, actions?.cwd ?? null) : 'Elsewhere'}</code>
            </div>
            <ul>
              {group.findings.map((f) => (
                <li key={f.index} className={dismissed.has(f.index) ? 'dismissed' : undefined} data-testid="review-finding">
                  <span className="review-finding-title">{f.title}</span>
                  {f.start !== null && (
                    <span className="meta">
                      {' '}
                      · line{f.start === f.end ? ` ${f.start}` : `s ${f.start}–${f.end}`}
                    </span>
                  )}
                  {dismissed.has(f.index) && <span className="meta"> · Dismissed</span>}
                  {f.body && <div className="review-finding-body">{f.body}</div>}
                </li>
              ))}
            </ul>
          </section>
        ))
      )}
      {actions && review.findings.length > 0 && (
        <div className="actions">
          <button onClick={() => actions.walk(row.key, row.text)}>Walk through in changes</button>
          <button className="primary" disabled={open.length === 0} onClick={() => actions.apply(row.key, row.text)}>
            Apply fixes
          </button>
        </div>
      )}
    </div>
  );
}

/** A change's counts as a link to it in Changes: "+61", "+22 −6". */
function ChangeCounts({ edits, path }: { edits: readonly Pick<FileEdit, 'added' | 'removed'>[]; path: string | null }) {
  const show = useContext(ShowChange);
  const added = edits.reduce((n, e) => n + e.added, 0);
  const removed = edits.reduce((n, e) => n + e.removed, 0);
  const counts = (
    <>
      {added > 0 && <span className="diff-add">+{added}</span>}
      {removed > 0 && <span className="diff-del"> −{removed}</span>}
    </>
  );
  if (!added && !removed) return null;
  if (!show) return <span className="change-counts">{counts}</span>;
  return (
    <button className="change-counts" title="Open in Changes" aria-label="Open in Changes" onClick={() => show(path)}>
      {counts}
    </button>
  );
}

interface Props {
  transcript: TranscriptState;
  view: View;
  /** The item to show, when a search result opened the thread. */
  at?: Place;
  /** The last item seen before this visit: the "New" line goes after it (`seen.ts`). */
  newSince?: string | null;
  /** What goes under the last turn: the next-step box. */
  after?: ReactNode;
  /** The prompt box that comments on the replies wait in (`drafts.ts`); none, no comments. */
  commentBox?: string | null;
}

export function Conversation({ transcript, view, at, newSince, after, commentBox }: Props) {
  const newRow = newSince ? firstNewRow(transcript.turns, view, newSince) : null;
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  const toggle = (key: string) =>
    setOpen((before) => {
      const next = new Set(before);
      if (!next.delete(key)) next.add(key);
      return next;
    });
  const scroller = useRef<HTMLDivElement>(null);
  const pinned = useRef(true);
  // Follow new output while the view is at the bottom; reading further up stays put.
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && pinned.current) el.scrollTop = el.scrollHeight;
  });
  // A search result's item, once per click, in place of the bottom. An item
  // this view doesn't draw (or an old thread's, which has no ids) leaves
  // the conversation where it was. The view then stays there until the user
  // scrolls: turns off screen have only a guessed height (`.turn` in the
  // stylesheet), so the scroll this makes can look like being at the bottom.
  const shownAt = useRef(0);
  const held = useRef(false);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el || !at || shownAt.current === at.n || transcript.turns.length === 0) return;
    shownAt.current = at.n;
    const row = [...el.querySelectorAll('[data-item]')].find((node) => node.getAttribute('data-item')?.split(' ').includes(at.item));
    if (!row) return;
    pinned.current = false;
    held.current = true;
    row.scrollIntoView({ block: 'center' });
  });
  const release = () => {
    held.current = false;
  };
  const jumped = () => {
    pinned.current = false;
    held.current = true;
  };
  return (
    <>
      <ConversationFind
        scroller={scroller}
        version={transcript}
        onJump={jumped}
      />
      <div
      className="transcript"
      ref={scroller}
      data-testid="transcript"
      onWheel={release}
      onPointerDown={release}
      onKeyDown={release}
      onTouchStart={release}
      onScroll={(e) => {
        const el = e.currentTarget;
        if (!held.current) pinned.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
      }}
    >
      {betweenTurns(transcript, 0)}
      {transcript.turns.map((turn, i) => (
        <Fragment key={turn.id}>
          <section className="turn">
            {turnRows(turn, view).map((row) => (
              <Fragment key={row.key}>
                {row.key === newRow && (
                  <div className="new-line" role="separator" aria-label="New since you last looked" data-testid="new-line">
                    New
                  </div>
                )}
                <RowView threadId={transcript.threadId} row={row} open={open} toggle={toggle} full={view === 'verbose'} />
              </Fragment>
            ))}
          </section>
          {betweenTurns(transcript, i + 1)}
        </Fragment>
      ))}
      {after && <div className="after-turns">{after}</div>}
      </div>
      {/* After the conversation, so it is there to mark as this is first drawn. */}
      {commentBox && <ReplyComments key={commentBox} scroller={scroller} version={transcript} box={commentBox} onJump={jumped} />}
    </>
  );
}

/** What the server said about the thread when `turns` turns had come and none ran. */
function betweenTurns(transcript: TranscriptState, turns: number) {
  const said = (transcript.notices ?? []).filter((n) => n.afterTurns === turns);
  if (!said.length) return null;
  return (
    <section className="turn">
      {said.map((n) => (
        <div key={n.key} className={`row note ${n.tone}`} data-testid="turn-note">
          {n.text}
        </div>
      ))}
    </section>
  );
}

/** A prompt as it was sent, the words it quotes set apart from what was written about them. */
function UserText({ text }: { text: string }) {
  const parts = quotesIn(text);
  if (!parts.some((p) => p.quote)) return <div className="user-text">{text}</div>;
  return (
    <div className="user-text">
      {parts.map((p, i) => (p.quote ? <blockquote key={i}>{shownQuote(p.text)}</blockquote> : <p key={i}>{p.text}</p>))}
    </div>
  );
}

/** What a scheduled job's run was told to do: Koda sent it, so it isn't drawn as the user's. */
function ScheduledPrompt({ row }: { row: Extract<Row, { kind: 'scheduled' }> }) {
  const openJob = useOpenJob();
  return (
    <div className="row scheduled-prompt" data-testid="scheduled-prompt" data-item={row.key}>
      <span>
        <ClockIcon size={14} /> Scheduled job: <button className="link inline" onClick={() => openJob(row.jobId)}>{row.name}</button>
      </span>
      <div className="job-prompt">{row.text}</div>
    </div>
  );
}

interface RowProps {
  threadId: string;
  row: Row;
  open: ReadonlySet<string>;
  toggle(key: string): void;
  full: boolean;
}

const RowView = memo(function RowView({ threadId, row, open, toggle, full }: RowProps) {
  const opened = full || open.has(row.key);
  switch (row.kind) {
    case 'user':
      return (
        <div className="row user" data-testid="user-message" data-item={row.key}>
          {row.attached.length > 0 && (
            <ul className="chips sent" aria-label="Attached">
              {row.attached.map((a, i) => (
                <li key={`${i}-${a.name}`} className="chip">
                  {a.kind !== 'image' ? <FileIcon /> : a.path ? <Thumbnail path={a.path} /> : <ImageIcon />}
                  <span className="chip-name">{a.name}</span>
                </li>
              ))}
            </ul>
          )}
          {row.text && <UserText text={row.text} />}
        </div>
      );
    case 'scheduled':
      return <ScheduledPrompt row={row} />;
    case 'received':
      return <Received row={row} />;
    case 'sent':
      return <Sent sent={row.sent} />;
    case 'message':
      return (
        <div className={`row message${row.streaming ? ' streaming' : ''}`} data-testid="agent-message" data-item={row.key}>
          <div data-comment-on={row.key}>
            <Markdown text={row.text} />
          </div>
          {!row.streaming && (
            <div className="message-actions">
              <CopyButton text={row.text} label="Copy message" />
            </div>
          )}
        </div>
      );
    case 'thought': {
      // Only the Thinking and Verbose views have these: the text is the point.
      // Open unless folded, under Claude Code's heading for it.
      const folded = open.has(`fold-${row.key}`);
      return (
        <div className="row thought" data-testid="thought">
          <button className="fold work" aria-expanded={!folded} onClick={() => toggle(`fold-${row.key}`)}>
            {row.running ? 'Thinking…' : 'Thought process'}
            {row.ms !== null && !row.running ? <span> · {workedFor(row.ms)}</span> : null}
            <span className="chevron" aria-hidden>
              {folded ? ' ›' : ' ⌄'}
            </span>
          </button>
          {!folded && <div className="thought-text">{row.text}</div>}
        </div>
      );
    }
    case 'lookups':
      return (
        <div className="row lookups" data-testid="lookups" data-item={row.calls.map((call) => call.id).join(' ')}>
          <button className="fold work" aria-expanded={opened} onClick={() => toggle(row.key)}>
            {row.label}
            {row.failed > 0 && <span className="failed"> · {row.failed} failed</span>}
            {row.notRun > 0 && <span> · {row.notRun} not run</span>}
          </button>
          {row.edits.length > 0 && (
            <ChangeCounts edits={row.edits} path={row.edits.length === 1 ? row.edits[0].path : null} />
          )}
          <span className="chevron fold-chevron" aria-hidden onClick={() => toggle(row.key)}>
            {opened ? ' ⌄' : ' ›'}
          </span>
          {/* Opened, as in the TUI: each call, with its output folded as a row of its own. */}
          {opened && (
            <div className="calls" data-testid="lookup-calls">
              <Readings readings={row.calls.flatMap((call) => call.macAppReading ?? [])} />
              {row.calls.map((call) =>
                call.macAppReading ? null : (
                  <ToolRow
                    key={call.id}
                    row={{ kind: 'tool', key: call.id, call, children: row.children[call.id] ?? [] }}
                    opened={full || open.has(call.id)}
                    toggle={toggle}
                    full={full}
                  />
                ),
              )}
            </div>
          )}
        </div>
      );
    case 'tool':
      return <ToolRow row={row} opened={opened} toggle={toggle} full={full} />;
    case 'compaction':
      return <div className="row note">{row.text}</div>;
    case 'job':
      return <JobCard threadId={threadId} itemId={row.key.slice('job-'.length)} change={row.change} />;
    case 'review':
      return <ReviewCard row={row} />;
    case 'note':
      return (
        <div className={`row note ${row.tone}`} data-testid="turn-note">
          {row.text}
        </div>
      );
  }
});

/** What a row of work read from the Mac's apps: how much, not all of it, which the Verbose view has. */
function Readings({ readings }: { readings: readonly MacAppReading[] }) {
  if (!readings.length) return null;
  const lines = readingLines(readings);
  const went = [...new Set(lines.flatMap((line) => line.wentTo ?? []))];
  return (
    <div className="mac-reading" data-testid="mac-reading">
      {lines.map(({ app, name, what, count }, i) => (
        <div key={i}>
          <MacAppIcon app={app} />
          <span className="mac-reading-what">
            <span>{name}</span> · {what}
          </span>
          <span>{count}</span>
        </div>
      ))}
      {went.length > 0 && <span className="private-goes">This text went to {went.join(' and ')}</span>}
    </div>
  );
}

function ToolRow({
  row,
  opened,
  toggle,
  full,
}: {
  row: Extract<Row, { kind: 'tool' }>;
  opened: boolean;
  toggle(key: string): void;
  full: boolean;
}) {
  const call = row.call;
  const { lines, hidden, exitCode } = shownOutput(call, opened);
  const ms = call.durationMs ?? null;
  const failed = call.status === 'failed' || (exitCode !== null && exitCode !== 0);
  return (
    <div className={`row tool status-${call.status}`} data-testid="tool-call" data-item={call.id}>
      <div className="tool-head">
        <span className={`dot ${call.effect ?? ''}`}>●</span> <code>{call.title}</code>
        {call.status === 'completed' &&
          (call.changes ?? []).map((change) => (
            <ChangeCounts
              key={change.path}
              edits={[diffCounts(change.diff, change.kind.type === 'add')]}
              path={change.path}
            />
          ))}
        {ms !== null && ms >= 1000 && <span className="meta"> · {workedFor(ms)}</span>}
        {failed && exitCode !== null && exitCode !== 0 && <span className="failed"> · exit {exitCode}</span>}
        {call.status === 'declined' && <span className="failed"> · declined</span>}
        {movedAfter(call) !== null && <span className="meta"> · moved to the background</span>}
      </div>
      {call.progress && call.status === 'inProgress' && <div className="meta">{call.progress}</div>}
      {row.children.length > 0 && call.status !== 'inProgress' && (
        <div className="meta">
          {call.status === 'cancelled' ? 'Stopped' : 'Done'} ({row.children.length} tool use{row.children.length === 1 ? '' : 's'}
          {ms !== null ? ` · ${workedFor(ms)}` : ''})
        </div>
      )}
      {(call.changes ?? []).map((change) => (
        <pre key={change.path} className="tool-diff">
          <DiffText text={change.diff} />
        </pre>
      ))}
      {lines.length > 0 && (
        <pre className="tool-out">
          {lines.map((line, i) => (
            <span key={i} className={line.stderr ? 'stderr' : undefined}>
              {line.text}
              {'\n'}
            </span>
          ))}
        </pre>
      )}
      {!full && (hidden > 0 || (opened && lines.length > 0)) && (
        <button className="fold more-lines" onClick={() => toggle(row.key)}>
          {opened ? 'Show less' : `… +${hidden} lines`}
        </button>
      )}
    </div>
  );
}
