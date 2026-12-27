// Find in the open file (Cmd+F in Files): in a Markdown file's page, and in
// the editor. The bar and its keys are the conversation's (`FindBar`).
import { foldedRanges, unfoldEffect } from '@codemirror/language';
import type { EditorSelection, StateEffect } from '@codemirror/state';
import { EditorView } from '@codemirror/view';
import { type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { setFound } from './CodeEditor';
import { FindBar, stepKey } from './FindBar';
import { type DrawnText, drawnText, lastUpTo, markFound, matchesIn, movedTo } from './findText';
import { MOVED } from './NoteView';

/** What is looked in: its text, and how a match of it shows. */
interface Surface {
  text: string;
  /** Which of the matches is the first at or under the top of what is on screen. */
  first(starts: readonly number[], length: number): number;
  mark(starts: readonly number[], length: number, current: number): void;
  /** Bring the match into view. */
  show(start: number, length: number): void;
  /** The keyboard goes back to it. */
  focus(): void;
}

/** So many matches are marked at most, around the current one: each is a part of the page to keep. */
const MAX_MARKED = 5_000;
/** The room the bar takes at the top, and a little at the bottom. */
const TOP = 56;
const BOTTOM = 40;

/** The folded callouts that `node` is hidden in. */
function foldsOver(node: Node): HTMLDetailsElement[] {
  const folds: HTMLDetailsElement[] = [];
  for (let inside = node.parentElement; inside?.parentElement; inside = inside.parentElement) {
    const at = inside.parentElement as HTMLDetailsElement;
    if (at.tagName === 'DETAILS' && !at.open && inside.tagName !== 'SUMMARY') folds.push(at);
  }
  return folds;
}

/** A Markdown file's page; `unfolded` are the callouts opened to show a match, folded again for the next. */
function pageSurface(page: HTMLElement, note: HTMLElement, bar: object, unfolded: Set<HTMLDetailsElement>): Surface {
  const drawn: DrawnText = drawnText(note);
  const view = page.ownerDocument.defaultView as Window & typeof globalThis;
  return {
    text: drawn.text,
    first(starts, length) {
      const top = page.getBoundingClientRect().top;
      // The block at the top, then the match in it: one can be a long table.
      const block = [...note.children].find((el) => el.getBoundingClientRect().bottom > top);
      const from = block ? drawn.nodes.findIndex((node) => block.contains(node) || Boolean(block.compareDocumentPosition(node) & Node.DOCUMENT_POSITION_FOLLOWING)) : -1;
      if (from < 0) return 0;
      let i = lastUpTo(starts, drawn.starts[from] - 1) + 1;
      for (const most = Math.min(i + 500, starts.length); i < most; i++) {
        const { bottom, height } = drawn.rangeAt(starts[i], length).getBoundingClientRect();
        if (height && bottom > top) break;
      }
      return i < starts.length ? i : 0;
    },
    mark(starts, length, current) {
      const from = Math.max(0, Math.min(current - MAX_MARKED / 2, starts.length - MAX_MARKED));
      const all = starts.slice(from, from + MAX_MARKED).map((start) => drawn.rangeAt(start, length));
      markFound(bar, all.length ? { view, all, current: all[current - from] ?? null } : null);
    },
    show(start, length) {
      const range = drawn.rangeAt(start, length);
      const folds = foldsOver(range.startContainer);
      // Still over it: another match in the same callout.
      for (const fold of unfolded) {
        if (fold.contains(range.startContainer)) continue;
        fold.open = false;
        unfolded.delete(fold);
      }
      for (const fold of folds) {
        fold.open = true;
        unfolded.add(fold);
      }
      // A wide table or line of code scrolls sideways by itself.
      for (let at = range.startContainer.parentElement; at && at !== page; at = at.parentElement) {
        if (at.scrollWidth <= at.clientWidth) continue;
        const [box, match] = [at.getBoundingClientRect(), range.getBoundingClientRect()];
        if (match.left < box.left || match.right > box.right) at.scrollLeft += match.left - box.left - at.clientWidth / 3;
      }
      const [box, match] = [page.getBoundingClientRect(), range.getBoundingClientRect()];
      if (match.top < box.top + TOP || match.bottom > box.bottom - BOTTOM) page.scrollTop += match.top - box.top - page.clientHeight * 0.4;
      page.dispatchEvent(new Event(MOVED));
    },
    focus: () => page.focus({ preventScroll: true }),
  };
}

function editorSurface(editor: EditorView): Surface {
  /** The match gone to, and where the cursor was. */
  let went: { start: number; cursor: EditorSelection } | null = null;
  return {
    text: editor.state.doc.toString(),
    first(starts) {
      const top = editor.lineBlockAtHeight(editor.scrollDOM.scrollTop).from;
      const i = lastUpTo(starts, top - 1) + 1;
      return i < starts.length ? i : 0;
    },
    mark(starts, length, current) {
      // Words that aren't there: what was gone to on the way to them doesn't count.
      if (!starts.length) went = null;
      editor.dispatch({ effects: setFound.of(starts.length ? { starts, length, current } : null) });
    },
    show(start, length) {
      const effects: StateEffect<unknown>[] = [];
      foldedRanges(editor.state).between(start, start + length, (from, to) => {
        // One that only touches the match hides none of it.
        if (from < start + length && to > start) effects.push(unfoldEffect.of({ from, to }));
      });
      effects.push(EditorView.scrollIntoView(start, { y: 'nearest', yMargin: TOP + 20, x: 'nearest', xMargin: 60 }));
      editor.dispatch({ effects });
      went = { start, cursor: editor.state.selection };
    },
    focus() {
      // The cursor goes to the match the user went to, unless they have put it somewhere since.
      if (went?.cursor.eq(editor.state.selection)) editor.dispatch({ selection: { anchor: went.start } });
      editor.focus();
    },
  };
}

interface Props {
  /** Holds the page, or the editor, and the bar. */
  around: RefObject<HTMLElement | null>;
  /** The editor when it is what shows, else null: the page is. */
  editor: EditorView | null;
  /** The file: another is looked in from what is on screen. */
  path: string;
  text: string;
  /** Changes with each Cmd+F: the keyboard goes to the bar. */
  asked: number;
  onClose(): void;
}

export function FileFind({ around, editor, path, text, asked, onClose }: Props) {
  const [query, setQuery] = useState('');
  const [shown, setShown] = useState({ count: 0, current: -1 });
  /** Counts the pages that came or went. */
  const [drawn, redraw] = useState(0);
  const box = useRef<HTMLInputElement>(null);
  const surface = useRef<Surface | null>(null);
  const starts = useRef<number[]>([]);
  /** Where the current match begins, to stay near it as the words or the text change. */
  const at = useRef<number | null>(null);
  /** The text it was in. */
  const was = useRef('');
  const unfolded = useRef(new Set<HTMLDetailsElement>());

  const asking = useRef(query);
  const take = useCallback((next: number, go: boolean) => {
    const [on, all, length] = [surface.current, starts.current, asking.current.length];
    const current = all.length ? next : -1;
    on?.mark(all, length, current);
    at.current = all[current] ?? at.current;
    if (go && on && current >= 0) on.show(all[current], length);
    setShown((was) => (was.count === all.length && was.current === current ? was : { count: all.length, current }));
  }, []);
  /** Look again: at a match for new words, else only marking what there is. */
  const look = useCallback(
    (go: boolean) => {
      const on = surface.current;
      const all = on ? matchesIn(on.text, asking.current) : [];
      if (on && at.current !== null) at.current = movedTo(was.current, on.text, at.current);
      was.current = on?.text ?? '';
      starts.current = all;
      if (!on || !all.length) return take(-1, false);
      const near = at.current === null ? on.first(all, asking.current.length) : lastUpTo(all, at.current - 1) + 1;
      take(near < all.length ? near : 0, go);
    },
    [take],
  );

  // What shows is another file, the same one with other text, or its other view.
  useLayoutEffect(() => {
    at.current = null;
  }, [path, editor]);
  // Not before the paint: the editor takes the text in an effect of its own, ahead of this one.
  useEffect(() => {
    if (!editor) return;
    surface.current = editorSurface(editor);
    look(false);
    return () => {
      // Its view goes with the pane.
      if (editor.dom.isConnected) editor.dispatch({ effects: setFound.of(null) });
    };
  }, [editor, path, text, look]);
  useLayoutEffect(() => {
    if (editor) return;
    const page = around.current?.querySelector<HTMLElement>('.note-page');
    const note = page?.querySelector<HTMLElement>('.note');
    if (!page || !note) {
      surface.current = null;
      look(false);
      return;
    }
    const folds = unfolded.current;
    const read = () => {
      surface.current = pageSurface(page, note, unfolded, folds);
      look(false);
    };
    read();
    // Pictures' names and links come in after the text.
    const view = page.ownerDocument.defaultView!;
    let frame = 0;
    const changes = new MutationObserver(() => {
      view.cancelAnimationFrame(frame);
      frame = view.requestAnimationFrame(read);
    });
    changes.observe(note, { childList: true, characterData: true, subtree: true });
    return () => {
      changes.disconnect();
      view.cancelAnimationFrame(frame);
      markFound(unfolded, null);
    };
  }, [around, editor, path, text, look, drawn]);
  // A file that can't be drawn as a page has none, and the next one's comes after it was looked for.
  useEffect(() => {
    const el = around.current;
    if (!el) return;
    let page = el.querySelector('.note-page');
    const changes = new MutationObserver(() => {
      const now = el.querySelector('.note-page');
      if (now !== page) redraw((n) => n + 1);
      page = now;
    });
    changes.observe(el, { childList: true });
    return () => changes.disconnect();
  }, [around]);

  const step = (by: 1 | -1) => {
    const { count, current } = shown;
    if (count) take((current + by + count) % count, true);
  };
  const latest = useRef(step);
  latest.current = step;

  useEffect(() => box.current?.select(), [asked]);
  // Cmd+G with the keyboard anywhere in the pane.
  useEffect(() => {
    const pane = around.current?.closest<HTMLElement>('.files-pane');
    if (!pane) return;
    const onKey = (e: KeyboardEvent) => {
      const by = stepKey(e);
      if (!by || e.defaultPrevented) return;
      e.preventDefault();
      latest.current(by);
    };
    pane.addEventListener('keydown', onKey);
    return () => pane.removeEventListener('keydown', onKey);
  }, [around]);

  return (
    <FindBar
      label="Find in file"
      testId="file-find"
      query={query}
      count={shown.count}
      current={shown.current}
      box={box}
      onQuery={(words) => {
        asking.current = words;
        setQuery(words);
        look(true);
      }}
      onStep={step}
      onClose={() => {
        onClose();
        surface.current?.focus();
      }}
    />
  );
}
