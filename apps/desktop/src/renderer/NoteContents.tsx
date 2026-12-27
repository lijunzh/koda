// A long note's contents: a mark for each heading along the page's left edge,
// and the list of them, which opens over the page when the marks are pointed
// at, as Claude Code's desktop app has beside a document. The marks say how
// far down the page is; a short note has none.
import { type RefObject, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';

interface Heading {
  text: string;
  /** How deep it is under the others, 0 to 2. */
  level: number;
}

/** So many headings make a note long enough. */
const MIN_HEADINGS = 3;
/** How long the marks are pointed at before the list opens, and how long it stays once the pointer has left. */
const OPEN_MS = 120;
const CLOSE_MS = 180;
/** A heading this near the top of the page is the one being read. */
const AT_TOP = 60;

/**
 * The headings of `note` that its contents list: its own, not those in a
 * callout or a quote, nor its title. They are its children, by `level` 1 to 6.
 */
export function contentsOf<T extends { level: number; text: string }>(headings: readonly T[]): Array<T & Heading> {
  const said = headings.filter((h) => h.text);
  const top = Math.min(...said.map((h) => h.level));
  // One alone above all others, and first, is the title.
  const title = said.length > 1 && said[0].level === top && said.filter((h) => h.level === top).length === 1 && top === 1;
  const listed = title ? said.slice(1) : said;
  if (listed.length < MIN_HEADINGS) return [];
  const first = Math.min(...listed.map((h) => h.level));
  return listed.map((h) => ({ ...h, level: Math.min(h.level - first, 2) }));
}

const headingsIn = (note: Element) =>
  contentsOf(
    [...note.children]
      .filter((el): el is HTMLElement => /^H[1-6]$/.test(el.tagName) && !el.classList.contains('note-title'))
      .map((el) => ({ el, level: Number(el.tagName[1]), text: el.textContent?.trim() ?? '' })),
  );

interface Props {
  /** The page, which scrolls. */
  page: RefObject<HTMLDivElement | null>;
  /** Changes with the note: its headings are read again. */
  note: string;
  /** Go to a heading of the page. */
  onGo(heading: HTMLElement): void;
  /** Told how to open the list from elsewhere; null while there is none. */
  onList?(open: (() => void) | null): void;
}

export function NoteContents({ page, note, onGo, onList }: Props) {
  const rail = useRef<HTMLElement>(null);
  const marks = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLOListElement>(null);
  const [headings, setHeadings] = useState<Heading[]>([]);
  const elements = useRef<HTMLElement[]>([]);
  const [at, setAt] = useState(-1);
  /** Open, and whether the keyboard goes into it. */
  const [open, setOpen] = useState<false | 'pointed' | 'keys'>(false);
  /** The heading just gone to, while the page is still there: at the page's end it can't be at the top. */
  const gone = useRef<{ index: number; top: number } | null>(null);

  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  const close = useCallback(() => {
    clearTimeout(timer.current);
    setOpen(false);
  }, []);

  // Before the page goes to its place, which the room for the marks moves.
  useLayoutEffect(() => {
    const el = rail.current!.closest('.note-page')!;
    // The list was the one before's. Its rows go, and the keyboard isn't left on nothing.
    if (list.current?.contains(el.ownerDocument.activeElement)) (el as HTMLElement).focus({ preventScroll: true });
    close();
    const found = headingsIn(el.querySelector('.note')!);
    elements.current = found.map((h) => h.el);
    el.classList.toggle('with-contents', found.length > 0);
    setHeadings((was) => (was.length === found.length && was.every((h, i) => h.text === found[i].text && h.level === found[i].level) ? was : found.map(({ text, level }) => ({ text, level }))));
    gone.current = null;
  }, [note, close]);

  const some = headings.length > 0;
  useEffect(() => {
    const el = page.current;
    const view = el?.ownerDocument.defaultView;
    if (!some || !el || !view) return;
    let frame = 0;
    const look = () => {
      frame = 0;
      if (!el.clientHeight) return;
      const top = el.getBoundingClientRect().top;
      let now = -1;
      if (gone.current && Math.abs(gone.current.top - el.scrollTop) < 1) now = gone.current.index;
      else {
        gone.current = null;
        if (el.scrollTop > 0 && el.scrollTop + el.clientHeight >= el.scrollHeight - 2) now = elements.current.length - 1;
        else while (now + 1 < elements.current.length && elements.current[now + 1].getBoundingClientRect().top - top < AT_TOP) now++;
      }
      setAt(now);
    };
    const later = () => (frame ||= view.requestAnimationFrame(look));
    look();
    el.addEventListener('scroll', later, { passive: true });
    // Pictures come in, callouts fold, and the pane is made wider.
    const sized = new ResizeObserver(later);
    sized.observe(el);
    sized.observe(el.querySelector('.note')!);
    return () => {
      view.cancelAnimationFrame(frame);
      sized.disconnect();
      el.removeEventListener('scroll', later);
    };
  }, [some, note, page]);

  useEffect(() => {
    if (!onList || !some) return;
    onList(() => setOpen('keys'));
    return () => onList(null);
  }, [onList, some]);

  // The one being read is in sight, among many marks and in the list.
  useLayoutEffect(() => {
    const [row, mark] = [list.current?.children[at] as HTMLElement | undefined, marks.current?.children[at] as HTMLElement | undefined];
    if (mark) marks.current!.scrollTop = mark.offsetTop - marks.current!.clientHeight / 2;
    if (open && row && list.current) list.current.scrollTop = row.offsetTop - list.current.clientHeight / 2;
    // The list stays where the user scrolls it while it is open.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [at, open]);
  useEffect(() => {
    // Where the arrow keys put it, if they brought it in.
    if (open !== 'keys' || list.current?.contains(list.current.ownerDocument.activeElement)) return;
    const rows = list.current?.querySelectorAll('button');
    (rows?.[Math.max(at, 0)] ?? rows?.[0])?.focus({ preventScroll: true });
    // Once, as it opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  // Esc closes the list wherever the keyboard is, before anything under it hears the key.
  useEffect(() => {
    const view = rail.current?.ownerDocument.defaultView;
    if (!open || !view) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      e.preventDefault();
      e.stopPropagation();
      if (list.current?.contains(view.document.activeElement)) marks.current?.focus();
      close();
    };
    view.addEventListener('keydown', onKey, true);
    return () => view.removeEventListener('keydown', onKey, true);
  }, [open, close]);

  const go = (index: number) => {
    const el = page.current;
    const heading = elements.current[index];
    if (!el || !heading) return;
    onGo(heading);
    gone.current = { index, top: el.scrollTop };
    setAt(index);
    close();
    // Its button goes: the keys that scroll are the page's.
    el.focus({ preventScroll: true });
  };

  return (
    <nav
      ref={rail}
      className="note-rail"
      aria-label="Contents"
      onPointerEnter={() => {
        clearTimeout(timer.current);
        if (!open) timer.current = setTimeout(() => setOpen((was) => was || 'pointed'), OPEN_MS);
      }}
      onPointerLeave={() => {
        clearTimeout(timer.current);
        if (open === 'pointed') timer.current = setTimeout(close, CLOSE_MS);
      }}
      onBlur={(e) => {
        if (open && e.relatedTarget && !e.currentTarget.contains(e.relatedTarget)) close();
      }}
      onKeyDown={(e) => {
        if (!open) return;
        const rows = [...list.current!.querySelectorAll('button')];
        const on = rows.indexOf(e.target as HTMLButtonElement);
        const to = { ArrowDown: on + 1, ArrowUp: on - 1, Home: 0, End: rows.length - 1 }[e.key];
        if (to === undefined) return;
        e.preventDefault();
        // The keyboard is in it now: it stays when the pointer goes.
        setOpen('keys');
        rows[Math.max(0, Math.min(rows.length - 1, to))]?.focus();
      }}
    >
      {some && (
        <button ref={marks} className="note-marks" aria-label="Show contents" aria-expanded={Boolean(open)} onClick={() => setOpen('keys')}>
          {headings.map((h, i) => (
            <span key={i} className={i === at ? 'current' : i < at ? 'read' : undefined} data-level={h.level} />
          ))}
        </button>
      )}
      {some && open && (
        <ol ref={list} className="note-contents">
          {headings.map((h, i) => (
            <li key={i}>
              <button data-level={h.level} title={h.text} aria-current={i === at ? 'location' : undefined} onClick={() => go(i)}>
                {h.text}
              </button>
            </li>
          ))}
        </ol>
      )}
    </nav>
  );
}
