// Commenting on what Koda wrote, as Claude's desktop app does: select words
// in a reply, or lines of a file in Files, and a Comment button shows beside
// them; a click opens a box to write in. Enter adds the comment to the
// prompt box, where several can wait, and Cmd+Enter sends them now. A click
// elsewhere keeps what was written; only Esc drops it. The words stay marked
// while their comment waits: in the conversation with the browser's
// highlights, as Find marks its matches, so its markup stays as it is.
//
// The button and the box are drawn on the page's body, over the pane the
// words are in and within its edges, so a pane that scrolls doesn't cut them.
import { EditorView } from '@codemirror/view';
import { type RefObject, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { setMarks } from './CodeEditor';
import { added, type Comment, editComment, type FileLines, fileQuote, followAll, locate, removeComment, startComment, whereOf, type Words } from './comments';
import { sendComments, useDraft } from './drafts';
import { CloseIcon } from './Icons';

/** Where something is in the window. */
interface Place {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

const GAP = 6;
const EDGE = 8;

/** Put `el` under the words at `words`, or over them when there is no room, within `pane`. */
function putBy(el: HTMLElement, words: Place, pane: Place, atEnd: boolean) {
  // A pane out of sight (behind another tab, or the panel at full width) hides what is over it.
  el.style.visibility = pane.right > pane.left ? '' : 'hidden';
  const { offsetWidth: width, offsetHeight: height } = el;
  const left = atEnd ? words.right - width / 2 : words.left;
  const under = words.bottom + GAP;
  const top = under + height > pane.bottom - EDGE ? words.top - GAP - height : under;
  el.style.left = `${Math.max(pane.left + EDGE, Math.min(left, pane.right - width - EDGE))}px`;
  el.style.top = `${Math.max(pane.top + EDGE, Math.min(top, pane.bottom - height - EDGE))}px`;
}

interface OverProps {
  doc: Document;
  /** The thread whose prompt box the comments wait in. */
  box: string;
  /** Where the words are now, and the pane they are in; null keeps the last place. */
  place(): { words: Place; pane: Place } | null;
}

/** Whether a press is on thread `box`'s own button, box or waiting comments: another pane's are elsewhere. */
const isOurs = (e: PointerEvent, box: string) =>
  (e.target as Element | null)?.closest?.('[data-comment-ui]')?.getAttribute('data-comment-ui') === box;

/** The button beside a selection. */
function CommentButton({ doc, box, place, onClick }: OverProps & { onClick(): void }) {
  const button = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    const at = place();
    if (at && button.current) putBy(button.current, at.words, at.pane, true);
  });
  return createPortal(
    <button
      ref={button}
      className="comment-button"
      data-comment-ui={box}
      // The selection stays, and the keyboard where it was, until the box opens.
      onMouseDown={(e) => e.preventDefault()}
      onClick={onClick}
    >
      Comment
    </button>,
    doc.body,
  );
}

interface BoxProps extends OverProps {
  comment: Comment;
  onNote(note: string): void;
  /** Close it: with what is written kept, or not. */
  onClose(keep: boolean, by: 'key' | 'click'): void;
  onSend(): void;
}

/** The box a comment is written in. */
function CommentBox({ doc, box, place, comment, onNote, onClose, onSend }: BoxProps) {
  const frame = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    const at = place();
    if (at && frame.current) putBy(frame.current, at.words, at.pane, false);
  });
  useEffect(() => {
    const el = field.current;
    el?.focus({ preventScroll: true });
    el?.setSelectionRange(el.value.length, el.value.length);
  }, [comment.id]);
  const close = useRef(onClose);
  close.current = onClose;
  // A click elsewhere adds the comment, once the click is done: added sooner,
  // it makes the prompt box taller, and what is over the box (a card's
  // buttons) would move from under the pointer.
  useEffect(() => {
    let away = false;
    const down = (e: PointerEvent) => {
      // The waiting comments open and remove their own.
      away = !isOurs(e, box);
    };
    const up = () => {
      if (away) setTimeout(() => close.current(true, 'click'));
      away = false;
    };
    doc.addEventListener('pointerdown', down, true);
    doc.addEventListener('pointerup', up, true);
    doc.addEventListener('pointercancel', up, true);
    return () => {
      doc.removeEventListener('pointerdown', down, true);
      doc.removeEventListener('pointerup', up, true);
      doc.removeEventListener('pointercancel', up, true);
    };
  }, [doc, box]);
  return createPortal(
    <div ref={frame} className="comment-box" data-comment-ui={box} data-testid="comment-box" role="group" aria-label="Comment">
      <textarea
        ref={field}
        rows={2}
        aria-label="Comment on the selected words"
        placeholder="Comment on this"
        value={comment.note}
        onChange={(e) => onNote(e.target.value)}
        onKeyDown={(e) => {
          // Enter that confirms an input method's candidate is the method's.
          if (e.nativeEvent.isComposing || e.keyCode === 229) return;
          const enter = e.key === 'Enter' && !e.shiftKey;
          if (!enter && e.key !== 'Escape') return;
          e.preventDefault();
          e.stopPropagation();
          if (e.repeat) return;
          if (!enter) onClose(false, 'key');
          else if (e.metaKey || e.ctrlKey) {
            // Nothing written: nothing to send, the prompt included.
            if (comment.note.trim()) onSend();
          }
          else onClose(true, 'key');
        }}
      />
      <div className="comment-box-foot">
        <button disabled={!comment.note.trim()} onClick={onSend}>
          Send now <kbd>⌘↵</kbd>
        </button>
        <button className="primary" disabled={!comment.note.trim()} onClick={() => onClose(true, 'key')}>
          Add <kbd>↵</kbd>
        </button>
      </div>
    </div>,
    doc.body,
  );
}

/** The comments waiting in thread `box`'s prompt box: a click goes back to one's words to edit it. */
export function CommentChips({ box, onFile }: { box: string; onFile?(): void }) {
  const [draft, edit] = useDraft(box);
  if (!draft.comments.length) return null;
  return (
    <ul className="comment-chips" data-comment-ui={box} data-testid="comments" aria-label="Comments that go with your message">
      {draft.comments.map((c) => (
        <li key={c.id} className="comment-chip">
          <button
            className="comment-chip-text"
            title="Edit this comment"
            onClick={() => {
              edit((d) => editComment(d, c.id));
              if ('path' in c) onFile?.();
            }}
          >
            <span>{c.note}</span>
            <span className="meta">{whereOf(c) ?? c.quote}</span>
          </button>
          <button className="chip-remove" aria-label="Remove this comment" onClick={() => edit((d) => removeComment(d, c.id))}>
            <CloseIcon />
          </button>
        </li>
      ))}
    </ul>
  );
}

// ── In the conversation ──────────────────────────────────────────────────

/** The reply an element of the conversation is in, if one can be commented on. */
const replyOf = (node: Node): HTMLElement | null =>
  (node instanceof Element ? node : node.parentElement)?.closest<HTMLElement>('[data-comment-on]') ?? null;

/** The text nodes under `root`, in order, without the buttons that copy it. */
function textNodes(root: Node): Text[] {
  const nodes: Text[] = [];
  if (root.nodeType === Node.TEXT_NODE) return [root as Text];
  const walker = root.ownerDocument!.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (!node.parentElement?.closest('.copy')) nodes.push(node as Text);
  }
  return nodes;
}

/** The words selected under `root`, when they are all in one reply. */
function selectedIn(root: HTMLElement): Words | null {
  const selection = root.ownerDocument.getSelection();
  if (!selection?.rangeCount || selection.isCollapsed) return null;
  const range = selection.getRangeAt(0);
  if (!root.contains(range.commonAncestorContainer)) return null;
  let reply: HTMLElement | null = null;
  let first: { node: Text; at: number } | null = null;
  let last: { node: Text; at: number } | null = null;
  // A selection of a whole paragraph can end at the start of what follows
  // it, so what counts is the text it holds, not where its ends are.
  for (const node of textNodes(range.commonAncestorContainer)) {
    if (!range.intersectsNode(node)) continue;
    const from = node === range.startContainer ? range.startOffset : 0;
    const to = node === range.endContainer ? range.endOffset : node.data.length;
    const text = node.data.slice(from, to);
    if (!text.trim()) continue;
    const on = replyOf(node);
    if (!on || (reply && on !== reply)) return null;
    reply = on;
    first ??= { node, at: from + text.length - text.trimStart().length };
    last = { node, at: from + text.trimEnd().length };
  }
  const quote = selection.toString().trim();
  if (!reply || !first || !last || !quote) return null;
  let start = 0;
  let end = 0;
  let text = '';
  for (const node of textNodes(reply)) {
    if (node === first.node) start = text.length + first.at;
    if (node === last.node) end = text.length + last.at;
    text += node.data;
  }
  return { item: reply.dataset.commentOn!, start, end, anchor: text.slice(start, end), quote };
}

/** Where `on`'s words are in the conversation now; null when it doesn't show them. */
function rangeOf(root: HTMLElement, on: Words): Range | null {
  const reply = root.querySelector<HTMLElement>(`[data-comment-on="${CSS.escape(on.item)}"]`);
  if (!reply) return null;
  const nodes = textNodes(reply);
  const at = locate(nodes.map((n) => n.data).join(''), on);
  if (!at) return null;
  const range = root.ownerDocument.createRange();
  let pos = 0;
  let started = false;
  for (const node of nodes) {
    const past = pos + node.data.length;
    if (!started && at.start < past) {
      range.setStart(node, at.start - pos);
      started = true;
    }
    if (started && at.end <= past) {
      range.setEnd(node, at.end - pos);
      return range;
    }
    pos = past;
  }
  return null;
}

/** Each conversation's marked words, waiting and being written: the page's highlights are one set for all of them. */
const marked = new Map<object, { waiting: Range[]; open: Range[] }>();

function mark(conversation: object, ranges: { waiting: Range[]; open: Range[] } | null) {
  if (ranges) marked.set(conversation, ranges);
  else marked.delete(conversation);
  const all = [...marked.values()];
  CSS.highlights.set('koda-comment', new Highlight(...all.flatMap((m) => m.waiting)));
  CSS.highlights.set('koda-commenting', new Highlight(...all.flatMap((m) => m.open)));
}

interface ReplyProps {
  /** The conversation's scrolling element. */
  scroller: RefObject<HTMLDivElement | null>;
  /** Changes whenever the conversation does. */
  version: unknown;
  /** The thread whose prompt box the comments wait in. */
  box: string;
  /** A comment's words were brought into view: the conversation stops following new output. */
  onJump(): void;
}

/** Commenting on the replies of a conversation. */
export function ReplyComments({ scroller, version, box, onJump }: ReplyProps) {
  const [draft, edit] = useDraft(box);
  const [selected, setSelected] = useState<Words | null>(null);
  const [, redraw] = useState(0);
  const open = draft.commenting && 'item' in draft.commenting ? draft.commenting : null;
  const self = useRef({});

  useEffect(() => {
    const root = scroller.current!;
    const doc = root.ownerDocument;
    const view = doc.defaultView!;
    let pressed = false;
    let asked = 0;
    // Once the browser has settled the selection: a click clears it after the button is up.
    const look = () => {
      view.cancelAnimationFrame(asked);
      asked = view.requestAnimationFrame(() => setSelected(pressed ? null : selectedIn(root)));
    };
    const down = (e: PointerEvent) => {
      if (isOurs(e, box)) return;
      pressed = true;
      setSelected(null);
    };
    const up = () => {
      pressed = false;
      look();
    };
    const moved = () => redraw((n) => n + 1);
    doc.addEventListener('pointerdown', down, true);
    doc.addEventListener('pointerup', up, true);
    doc.addEventListener('pointercancel', up, true);
    doc.addEventListener('selectionchange', look);
    root.addEventListener('scroll', moved, { passive: true });
    // The pane, the prompt box or the window changed size.
    const resized = new ResizeObserver(moved);
    resized.observe(root);
    return () => {
      view.cancelAnimationFrame(asked);
      doc.removeEventListener('pointerdown', down, true);
      doc.removeEventListener('pointerup', up, true);
      doc.removeEventListener('pointercancel', up, true);
      doc.removeEventListener('selectionchange', look);
      root.removeEventListener('scroll', moved);
      resized.disconnect();
    };
  }, [scroller, box]);

  // Mark the words, found again as the conversation is drawn again.
  useLayoutEffect(() => {
    const root = scroller.current;
    if (!root) return;
    const find = (cs: Comment[]) => cs.flatMap((c) => ('item' in c && rangeOf(root, c)) || []);
    mark(self.current, { waiting: find(draft.comments.filter((c) => c.id !== open?.id)), open: open ? find([open]) : [] });
    // What is written in the box moves no words.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [draft.comments, open?.id, version, scroller]);
  useEffect(() => {
    const conversation = self.current;
    return () => mark(conversation, null);
  }, []);

  // A comment opened from the prompt box: its words come into view.
  useEffect(() => {
    const root = scroller.current;
    const range = root && open && rangeOf(root, open);
    if (!range) return;
    const words = range.getBoundingClientRect();
    const pane = root.getBoundingClientRect();
    if (words.top >= pane.top && words.bottom <= pane.bottom) return;
    onJump();
    range.startContainer.parentElement?.scrollIntoView({ block: 'center' });
    redraw((n) => n + 1);
    // Once per comment opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open?.id]);

  const doc = scroller.current?.ownerDocument;
  const root = scroller.current;
  if (!doc || !root) return null;
  const place = (on: Words) => () => {
    const pane = root.getBoundingClientRect();
    const rects = [...(rangeOf(root, on)?.getClientRects() ?? [])].filter((r) => r.width > 0);
    // Words the conversation doesn't show (another view, or compacted): the box is at its foot.
    if (!rects.length) return { words: { left: pane.left, right: pane.left, top: pane.bottom, bottom: pane.bottom }, pane };
    const end = rects[rects.length - 1];
    return { words: { left: Math.min(...rects.map((r) => r.left)), right: end.right, top: rects[0].top, bottom: end.bottom }, pane };
  };
  if (open) {
    return (
      <CommentBox
        doc={doc}
        box={box}
        place={place(open)}
        comment={open}
        onNote={(note) => edit((d) => (d.commenting ? { ...d, commenting: { ...d.commenting, note } } : d))}
        onClose={(keep, by) => {
          edit((d) => (d.commenting?.id !== open.id ? d : keep ? added(d) : { ...d, commenting: null }));
          if (by === 'key') focusPrompt(root);
        }}
        onSend={() => {
          sendComments(box);
          focusPrompt(root);
        }}
      />
    );
  }
  if (!selected) return null;
  return (
    <CommentButton
      doc={doc}
      box={box}
      place={place(selected)}
      onClick={() => {
        doc.getSelection()?.removeAllRanges();
        setSelected(null);
        edit((d) => startComment(d, selected));
      }}
    />
  );
}

/** The keyboard goes to the prompt box of the conversation `root` is in. */
function focusPrompt(root: HTMLElement) {
  root.closest('[data-request-scope]')?.querySelector<HTMLElement>('[data-prompt-box]')?.focus();
}

// ── In Files ─────────────────────────────────────────────────────────────

/** The lines selected in the editor, whole; null when nothing is. */
function selectedLines(editor: EditorView, path: string): FileLines | null {
  const { main } = editor.state.selection;
  const { doc } = editor.state;
  const chosen = doc.sliceString(main.from, main.to);
  // With the keyboard elsewhere, the selection is one left behind.
  if (!chosen.trim() || (editor.root as ShadowRoot).activeElement !== editor.contentDOM) return null;
  const from = doc.lineAt(main.from);
  const last = doc.lineAt(main.to);
  // A selection that ends where a line begins doesn't hold that line.
  const to = main.to === last.from && last.number > from.number ? doc.line(last.number - 1) : last;
  const lines = [from.number, to.number] as const;
  return { path, before: doc.toString(), lines, now: lines, quote: fileQuote(doc.sliceString(from.from, to.to), chosen) };
}

interface FileProps {
  editor: EditorView;
  /** Called when the editor's selection, text or size changed. */
  heard: RefObject<(() => void) | null>;
  path: string;
  /** The thread whose prompt box the comments wait in. */
  box: string;
}

/** Opens in Files the file of a comment that is opened from the prompt box; `open` says whether it could. */
export function OpenCommented({ box, path, open, onShown }: { box: string; path: string | null; open(path: string): Promise<boolean>; onShown(path: string): void }) {
  const [{ commenting }, edit] = useDraft(box);
  useEffect(() => {
    if (!commenting || !('path' in commenting)) return;
    const wanted = commenting.path;
    if (wanted === path) return onShown(wanted);
    // Closed again when the file can't be opened, for the next click to try.
    void open(wanted).then((opened) => (opened ? onShown(wanted) : edit((d) => (d.commenting?.id === commenting.id ? added(d) : d))));
    // Once per comment opened: another file picked meanwhile stays.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [commenting?.id]);
  return null;
}

/** How long typing rests before the comments on the file follow it; until then the editor moves their marks. */
const SETTLED_MS = 100;

/** Commenting on the lines of the file open in Files. */
export function FileComments({ editor, heard, path, box }: FileProps) {
  const [draft, edit] = useDraft(box);
  const [selected, setSelected] = useState<FileLines | null>(null);
  const [, redraw] = useState(0);
  const open = draft.commenting && 'path' in draft.commenting && draft.commenting.path === path ? draft.commenting : null;
  // The text once typing rests: finding every comment's lines in a long file takes a moment.
  const [text, setText] = useState(editor.state.doc);
  const latest = editor.state.doc;
  useEffect(() => {
    if (latest === text) return;
    const timer = setTimeout(() => setText(latest), SETTLED_MS);
    return () => clearTimeout(timer);
  }, [latest, text]);

  useEffect(() => {
    const doc = editor.dom.ownerDocument;
    const view = doc.defaultView!;
    let pressed = false;
    let asked = 0;
    // Outside the editor's own update, which may be where this is heard from.
    const look = () => {
      view.cancelAnimationFrame(asked);
      asked = view.requestAnimationFrame(() => {
        setSelected(pressed ? null : selectedLines(editor, path));
        redraw((n) => n + 1);
      });
    };
    const down = (e: PointerEvent) => {
      if (isOurs(e, box)) return;
      pressed = true;
      setSelected(null);
    };
    const up = () => {
      pressed = false;
      look();
    };
    const moved = () => redraw((n) => n + 1);
    heard.current = look;
    look();
    doc.addEventListener('pointerdown', down, true);
    doc.addEventListener('pointerup', up, true);
    doc.addEventListener('pointercancel', up, true);
    editor.scrollDOM.addEventListener('scroll', moved, { passive: true });
    const resized = new ResizeObserver(moved);
    resized.observe(editor.scrollDOM);
    return () => {
      heard.current = null;
      resized.disconnect();
      view.cancelAnimationFrame(asked);
      doc.removeEventListener('pointerdown', down, true);
      doc.removeEventListener('pointerup', up, true);
      doc.removeEventListener('pointercancel', up, true);
      editor.scrollDOM.removeEventListener('scroll', moved);
    };
  }, [editor, heard, path, box]);

  // The file changed around the lines: the comments say which they are now.
  useEffect(() => {
    edit((d) => followAll(d, path, editor.state.doc.toString()));
  }, [editor, path, text, draft.comments, edit]);

  /** Where the lines of `on` are in the editor; those they were when the file has changed them. */
  const spot = (on: FileLines) => {
    const { doc } = editor.state;
    const [from, to] = on.now ?? on.lines;
    return { start: doc.line(Math.min(from, doc.lines)).from, end: doc.line(Math.min(to, doc.lines)).to };
  };

  // Mark the lines.
  useEffect(() => {
    const here = draft.comments.filter((c): c is Comment & FileLines => 'path' in c && c.path === path && c.id !== open?.id);
    const all = [...here, ...(open ? [open] : [])].filter((c) => c.now);
    editor.dispatch({ effects: setMarks.of(all.map((c) => ({ ...spot(c), open: c === open }))) });
    // What is written in the box moves no lines.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editor, path, draft.comments, open?.id, open?.now, text]);

  // A comment opened from the prompt box: its lines come into view.
  useEffect(() => {
    if (!open) return;
    const view = editor.dom.ownerDocument.defaultView!;
    // Once the editor has drawn the file it was just given.
    const asked = view.requestAnimationFrame(() => {
      const { start } = spot(open);
      const at = editor.coordsAtPos(start);
      const pane = editor.scrollDOM.getBoundingClientRect();
      if (at && at.top >= pane.top && at.bottom <= pane.bottom) return;
      editor.dispatch({ effects: EditorView.scrollIntoView(start, { y: 'center' }) });
    });
    return () => view.cancelAnimationFrame(asked);
    // Once per comment opened.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editor, open?.id]);

  const place = (on: FileLines) => () => {
    const pane = editor.scrollDOM.getBoundingClientRect();
    const { start, end } = spot(on);
    const from = editor.coordsAtPos(start);
    const to = editor.coordsAtPos(end, -1);
    // Scrolled so far that the editor doesn't draw them: at the edge they are past.
    const above = editor.lineBlockAtHeight(editor.scrollDOM.scrollTop).from > start;
    const edge = above ? pane.top : pane.bottom;
    return {
      words: { left: from?.left ?? pane.left, right: to?.right ?? pane.left, top: from?.top ?? edge, bottom: to?.bottom ?? edge },
      pane,
    };
  };
  const doc = editor.dom.ownerDocument;
  if (open) {
    return (
      <CommentBox
        doc={doc}
        box={box}
        place={place(open)}
        comment={open}
        onNote={(note) => edit((d) => (d.commenting ? { ...d, commenting: { ...d.commenting, note } } : d))}
        onClose={(keep, by) => {
          edit((d) => (d.commenting?.id !== open.id ? d : keep ? added(d) : { ...d, commenting: null }));
          if (by === 'key') editor.focus();
        }}
        onSend={() => {
          sendComments(box);
          editor.focus();
        }}
      />
    );
  }
  if (!selected) return null;
  return (
    <CommentButton
      doc={doc}
      box={box}
      place={place(selected)}
      onClick={() => {
        const { main } = editor.state.selection;
        editor.dispatch({ selection: { anchor: main.head } });
        setSelected(null);
        edit((d) => startComment(d, selected));
      }}
    />
  );
}
