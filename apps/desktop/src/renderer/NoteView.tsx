// A Markdown file as a page to read: what the Files pane shows of one until
// Source is picked, as Claude Code's desktop app opens a `.md` file rendered.
// Links between notes, callouts and the name on top are Obsidian's
// (`noteText.ts`); properties as a short list and tables that scroll sideways
// are Claude's.
import { Component, createContext, memo, type ReactNode, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import ReactMarkdown, { type Components } from 'react-markdown';
import rehypeHighlight from 'rehype-highlight';
import remarkGfm from 'remark-gfm';
import type { NoteNames } from '../main/files';
import { CalloutIcon, ChevronRightIcon, ImageIcon } from './Icons';
import { codeBlock } from './Markdown';
import { belowRoot, besideNote, findNote, headingKey, isMarkdown, noteName, noteParts, remarkNote, splitAddress, splitTarget } from './noteText';

/** Where the page shows: at a heading, or as far down as it was left. */
export interface Place {
  /** Tells two visits of the same page apart. */
  visit: number;
  heading: string | null;
  top: number;
}

interface Links {
  /** Whether no file has the name: known once the files are listed. */
  missing(target: string): boolean;
  /** Follow it; `at` is what was clicked. */
  follow(target: string, at: HTMLElement): void;
  /** Follow a Markdown link's address. */
  followPath(href: string, at: HTMLElement): void;
}
const NoteLinks = createContext<Links | null>(null);

/**
 * A link inside the app. Not a `button`, which wouldn't break over two lines
 * with the text around it, and without an address, which a click with Cmd
 * would open.
 */
function InnerLink({ className, title, onFollow, children }: { className?: string; title?: string; onFollow(at: HTMLElement): void; children: ReactNode }) {
  return (
    <a
      role="link"
      tabIndex={0}
      className={className}
      title={title}
      onClick={(e) => {
        // In a callout's title, not a click that folds it.
        e.preventDefault();
        onFollow(e.currentTarget);
      }}
      onKeyDown={(e) => {
        if (e.key !== 'Enter') return;
        e.preventDefault();
        onFollow(e.currentTarget);
      }}
    >
      {children}
    </a>
  );
}

/** `[[Note]]`, or `![[file]]`: an embedded file is its name for now, a note's a link to it. */
function NoteLink({ to = '', embed, children }: { to?: string; embed?: boolean; children?: ReactNode }) {
  const links = useContext(NoteLinks);
  const missing = links?.missing(to) ?? false;
  const { note } = splitTarget(to);
  const file = /\.[A-Za-z0-9]{1,5}$/.test(note) && !isMarkdown(note);
  if (embed && file) {
    return (
      <span className="note-embed" title={to}>
        <ImageIcon size={16} />
        {children}
      </span>
    );
  }
  return (
    <InnerLink className={missing ? 'missing' : undefined} title={missing ? 'No note has this name' : to} onFollow={(at) => links?.follow(to, at)}>
      {children}
    </InnerLink>
  );
}

interface CalloutProps {
  kind?: string;
  fold?: string;
  children?: ReactNode;
}
const Callout = ({ kind, fold, children }: CalloutProps) =>
  fold ? (
    <details className={`callout ${kind}`} open={fold === '+'}>
      {children}
    </details>
  ) : (
    <div className={`callout ${kind}`}>{children}</div>
  );
function CalloutTitle({ kind = 'note', fold, children }: CalloutProps) {
  const Title = fold ? 'summary' : 'div';
  return (
    <Title className="callout-title">
      <CalloutIcon kind={kind} />
      <span>{children}</span>
      {fold && (
        <span className="callout-fold">
          <ChevronRightIcon size={14} />
        </span>
      )}
    </Title>
  );
}

const components = {
  pre: codeBlock,
  table({ children, node: _node, ...rest }) {
    return (
      <div className="note-table">
        <table {...rest}>{children}</table>
      </div>
    );
  },
  a: function NoteAnchor({ href, children }) {
    const links = useContext(NoteLinks);
    if (href && URL.canParse(href) && new URL(href).host) {
      return (
        <a className="web" href={href} target="_blank" rel="noreferrer" title={href}>
          {children}
        </a>
      );
    }
    // An address the app doesn't open (`mailto:`): shown, not followed.
    if (!href || /^[a-z][a-z0-9+.-]*:/i.test(href)) return <span title={href}>{children}</span>;
    return (
      <InnerLink title={href} onFollow={(at) => links?.followPath(href, at)}>
        {children}
      </InnerLink>
    );
  },
  // The window loads nothing by itself: an image is its name.
  img({ alt, src }) {
    return (
      <span className="note-embed" title={typeof src === 'string' ? src : undefined}>
        <ImageIcon size={16} />
        {alt || (typeof src === 'string' && src.split('/').pop()) || 'Image'}
      </span>
    );
  },
  'note-link': NoteLink,
  'note-callout': Callout,
  'note-callout-title': CalloutTitle,
} as Components;

const remarkPlugins = [remarkGfm, remarkNote];
const rehypePlugins = [[rehypeHighlight, { detect: false, plainText: ['diff'] }]] as never[];

/** The note's text, drawn again only when it changes: its links ask what they need. */
const Body = memo(function Body({ text }: { text: string }) {
  return (
    <ReactMarkdown remarkPlugins={remarkPlugins} rehypePlugins={rehypePlugins} components={components}>
      {text}
    </ReactMarkdown>
  );
});

// --- The files a note's links can name --------------------------------------

/** How long a list of files is taken as it is: opening the next note asks again after it. */
const FRESH_MS = 5_000;
/** Each thread's last list, for the notes in the same folder: another folder may be in another vault. */
const listed = new Map<string, { at: number; folder: string; names: NoteNames }>();
const folderOf = (path: string) => path.slice(0, path.lastIndexOf('/') + 1);

const list = async (threadId: string, path: string): Promise<NoteNames> => {
  const names = await window.koda.noteNames({ threadId, path });
  listed.set(threadId, { at: Date.now(), folder: folderOf(path), names });
  return names;
};

/** The files' names around the note at `path`, once they are listed, and a way to list them now. */
function useNoteNames(threadId: string, path: string, wanted: boolean): [NoteNames | null, () => Promise<NoteNames>] {
  // With the folder they were listed for: a list that comes late, or stays
  // from the note before, may be another vault's.
  const [held, setHeld] = useState<{ folder: string; names: NoteNames } | null>(null);
  const folder = folderOf(path);
  const current = useRef(folder);
  current.current = folder;
  const relist = useCallback(async () => {
    const names = await list(threadId, path);
    if (current.current === folder) setHeld({ folder, names });
    return names;
  }, [threadId, path, folder]);
  useEffect(() => {
    if (!wanted) return;
    const kept = listed.get(threadId);
    const same = kept?.folder === folder ? kept : null;
    if (same) setHeld(same);
    if (same && Date.now() - same.at < FRESH_MS) return;
    // Not listed: a link says so when it is followed.
    relist().catch(() => {});
  }, [threadId, folder, wanted, relist]);
  return [held?.folder === folder ? held.names : null, relist];
}

// --- The page ----------------------------------------------------------------

interface Props {
  threadId: string;
  /** The file, by its path in the thread's folder. */
  path: string;
  text: string;
  place: Place;
  /** Go to a file, at a heading of it; whether it opened. */
  onOpen(path: string, heading: string | null): Promise<boolean>;
  /** How far down the page is, told when it goes. */
  onLeave(visit: number, top: number): void;
}

/** How long what a link had to say stays. */
const SAID_MS = 2600;

/** The heading of `page` that a link names; of `A#B`, the last. */
function headingIn(page: HTMLElement, heading: string): HTMLElement | null {
  const wanted = headingKey(heading.split('#').pop()!);
  if (!wanted) return null;
  return [...page.querySelectorAll<HTMLElement>('h1, h2, h3, h4, h5, h6')].find((h) => headingKey(h.textContent ?? '') === wanted) ?? null;
}

const scrollTo = (page: HTMLElement, el: HTMLElement) => {
  page.scrollTop += el.getBoundingClientRect().top - page.getBoundingClientRect().top - 18;
};

/** The page, or `instead` when a file can't be drawn as one: nested too deep, say. A new file is tried again. */
export class NoteBoundary extends Component<{ file: string; instead: ReactNode; children: ReactNode }, { failed: string | null }> {
  override state = { failed: null as string | null };
  static getDerivedStateFromError() {
    return { failed: '' };
  }
  override componentDidCatch() {
    this.setState({ failed: this.props.file });
  }
  override componentDidUpdate() {
    if (this.state.failed && this.state.failed !== this.props.file) this.setState({ failed: null });
  }
  override render() {
    return this.state.failed === null ? this.props.children : this.props.instead;
  }
}

export function NoteView({ threadId, path, text, place, onOpen, onLeave }: Props) {
  const page = useRef<HTMLDivElement>(null);
  const { properties, body } = useMemo(() => noteParts(text), [text]);
  const [names, relist] = useNoteNames(threadId, path, body.includes('[['));
  const [said, setSaid] = useState<{ words: string; left: number; top: number } | null>(null);

  useEffect(() => {
    if (!said) return;
    const timer = setTimeout(() => setSaid(null), SAID_MS);
    return () => clearTimeout(timer);
  }, [said]);

  // To the place asked for once the page is drawn, and its own place told
  // before it goes. The text read again from disk leaves the page where it is.
  const leave = useRef(onLeave);
  leave.current = onLeave;
  useLayoutEffect(() => {
    const el = page.current!;
    setSaid(null);
    const heading = place.heading === null ? null : headingIn(el, place.heading);
    let top: number | null = null;
    const settle = () => {
      if (heading) {
        scrollTo(el, heading);
        heading.classList.add('landed');
      } else el.scrollTop = place.top;
      top = el.scrollTop;
    };
    const scrolled = () => top !== null && el.clientHeight > 0 && (top = el.scrollTop);
    el.addEventListener('scroll', scrolled, { passive: true });
    // Behind another pane it has no height, and can't scroll until it is shown.
    const shown = new ResizeObserver(() => {
      if (!el.clientHeight) return;
      shown.disconnect();
      settle();
    });
    if (el.clientHeight) settle();
    else shown.observe(el);
    return () => {
      shown.disconnect();
      el.removeEventListener('scroll', scrolled);
      heading?.classList.remove('landed');
      if (top !== null) leave.current(place.visit, top);
    };
    // `place` is the visit's: one object as long as it lasts.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [path, place.visit]);

  const links = useMemo<Links>(() => {
    const say = (words: string, at: HTMLElement) => {
      const el = page.current;
      if (!el || !at.isConnected) return;
      const [around, link] = [el.getBoundingClientRect(), at.getBoundingClientRect()];
      setSaid({
        words,
        left: Math.max(8, Math.min(link.left - around.left, around.width - 280)),
        top: link.bottom - around.top + el.scrollTop + 6,
      });
    };
    // Another file opened while this one was looked for: that is where the user is.
    const open = (file: string, heading: string | null, at: HTMLElement) => {
      if (at.isConnected) void onOpen(file, heading);
    };
    /** To a heading of this note. */
    const here = (heading: string | null, at: HTMLElement) => {
      if (heading && page.current && headingIn(page.current, heading)) open(path, heading, at);
      else say(`There is no heading “${heading ?? ''}” in this note.`, at);
    };
    return {
      missing: (target) => Boolean(names?.all) && findNote(names!, path, splitTarget(target).note) === null,
      follow(target, at) {
        const { note, heading } = splitTarget(target);
        if (!note) return here(heading, at);
        void (async () => {
          let found = names && findNote(names, path, note);
          if (!found) {
            // Made since the files were listed, or not listed yet: looked for again before it is missing.
            const now = await relist();
            found = findNote(now, path, note);
            if (!found) return say(now.all ? `No note is called “${note}”.` : `“${note}” isn't in the folders Koda looked through; there are too many for all.`, at);
          }
          open(found, heading, at);
        })().catch(() => say("Koda couldn't look for this note.", at));
      },
      followPath(href, at) {
        const { note, heading } = splitAddress(href);
        if (!note) {
          // A footnote and its way back have ids; headings go by their words.
          const el = page.current;
          const marked = el && heading ? el.querySelector<HTMLElement>(`#${CSS.escape(heading)}`) : null;
          return marked ? scrollTo(el!, marked) : here(heading, at);
        }
        void (async () => {
          const there = async (file: string | null) => file !== null && (await window.koda.fileExists({ threadId, path: file })) && file;
          const found = (await there(besideNote(path, note))) || (await there(belowRoot((names ?? (await relist())).root, note)));
          if (found) open(found, heading, at);
          else say(`There is no file “${note}” here.`, at);
        })().catch(() => say("Koda couldn't look for this file.", at));
      },
    };
  }, [names, relist, path, onOpen, threadId]);

  // A note with a title of its own shows that one.
  const titled = /^\s*#\s/.test(body);
  return (
    // Focusable, for the keys that scroll.
    <div className="note-page" ref={page} tabIndex={0} role="document" aria-label={noteName(path)} data-testid="note-page">
      <article className="md note">
        {!titled && <h1>{noteName(path)}</h1>}
        {properties.length > 0 && (
          <dl className="note-properties">
            {properties.map(([key, value], i) => (
              <div key={i}>
                <dt>{key}</dt>
                <dd>{value}</dd>
              </div>
            ))}
          </dl>
        )}
        <NoteLinks.Provider value={links}>
          {/* Each file's own: what was unfolded in one isn't in the next. */}
          <Body key={path} text={body} />
        </NoteLinks.Provider>
      </article>
      {said && (
        <div className="note-said" role="status" style={{ left: said.left, top: said.top }}>
          {said.words}
        </div>
      )}
    </div>
  );
}
