// A Markdown file as a page to read: what the Files pane shows of one until
// Source is picked, as Claude Code's desktop app opens a `.md` file rendered.
// Links between notes, callouts and the name on top are Obsidian's
// (`noteText.ts`); properties as a short list and tables that scroll sideways
// are Claude's.
import { Component, createContext, memo, type ReactNode, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import ReactMarkdown, { type Components } from 'react-markdown';
import rehypeHighlight from 'rehype-highlight';
import remarkGfm from 'remark-gfm';
import type { NoteNames, Vault } from '../main/files';
import { CalloutIcon, ChevronRightIcon, FileIcon, ImageIcon } from './Icons';
import { FileCard, Picture, useLookAgain } from './Picture';
import { Watches } from './Watch';
import { codeBlock } from './Markdown';
import { NoteContents } from './NoteContents';
import { isMarkdown } from '../openedFiles';
import { belowRoot, besideNote, fileKind, findNote, headingKey, noteName, noteParts, remarkNote, sizedWords, splitAddress, splitTarget } from './noteText';

/** Where the page shows: at a heading, or as far down as it was left. */
export interface Place {
  /** Tells two visits of the same page apart. */
  visit: number;
  heading: string | null;
  top: number;
}

interface Links {
  threadId: string;
  /** The file an embed names: null when there is none, undefined until the files are listed. */
  file(target: string): string | null | undefined;
  /** An embed whose file isn't there is shown, until the answer is called: the page looks again for all of them together. */
  lost(kind: 'name' | 'address'): () => void;
  /** Counts the times it has. */
  looks: number;
  /** The file a Markdown picture's address names; null when there is none. */
  beside(href: string): Promise<string | null>;
  /** Whether no file has the name: known once the files are listed. */
  missing(target: string): boolean;
  /** Follow it; `at` is what was clicked. */
  follow(target: string, at: HTMLElement): void;
  /** Follow a Markdown link's address. */
  followPath(href: string, at: HTMLElement): void;
}
const NoteLinks = createContext<Links | null>(null);
/** Inside a link's words, where another link can't be. */
const InLink = createContext(false);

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

/** A file set into a note: the picture, or a card that opens it. */
function Embedded({ path, label, width, height, onMissing }: { path: string; label: string; width?: number; height?: number; onMissing(): () => void }) {
  const links = useContext(NoteLinks)!;
  const inLink = useContext(InLink);
  if (inLink && !fileKind(path).picture) return <Named name={label} title={path} />;
  return fileKind(path).picture ? (
    <Picture threadId={links.threadId} path={path} label={label} width={width} height={height} inLink={inLink} onMissing={onMissing} />
  ) : (
    <FileCard threadId={links.threadId} path={path} name={label} />
  );
}

/** A file set into a note that can't be shown: its name, and why when that is known. */
function Named({ name, title, missing }: { name: ReactNode; title?: string; missing?: 'name' | 'address' }) {
  const lost = useContext(NoteLinks)?.lost;
  useEffect(() => (missing ? lost?.(missing) : undefined), [missing, lost]);
  return (
    <span className={missing ? 'note-embed missing' : 'note-embed'} title={title}>
      {fileKind(title ?? '').picture ? <ImageIcon size={16} /> : <FileIcon size={16} />}
      {name}
      {missing && " isn't there"}
    </span>
  );
}

/** `![words](address)`: a picture of the folder. One on the web is a link to it: a note loads nothing by itself. */
function MarkdownPicture({ alt, src }: { alt?: string; src?: string }) {
  const links = useContext(NoteLinks);
  const inLink = useContext(InLink);
  const [found, setFound] = useState<{ src: string; path: string | null } | null>(null);
  /** The picture found isn't there any more: its address may lead to another file now. */
  const left = useRef(false);
  const lost = links?.lost;
  const onMissing = useCallback(() => {
    left.current = true;
    const done = lost?.('address');
    return () => {
      left.current = false;
      done?.();
    };
  }, [lost]);
  const [words, size] = sizedWords(alt ?? '');
  const web = src && URL.canParse(src) && new URL(src).host ? new URL(src) : null;
  const local = web || !src ? null : src;
  useEffect(() => {
    // Found: from here on it is the picture's own to follow.
    if (!local || !links || (found?.src === local && found.path && !left.current)) return;
    let current = true;
    links.beside(local).then(
      (path) => current && setFound({ src: local, path }),
      () => current && setFound({ src: local, path: null }),
    );
    return () => {
      current = false;
    };
    // What it asks changes with the files listed, and is worth asking again with each look.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [local, links?.beside, links?.looks]);
  if (web && !inLink) {
    return (
      <a className="note-embed web" href={src} target="_blank" rel="noreferrer" title={`Open the image in your browser: ${src}`}>
        <ImageIcon size={16} />
        {words || 'Image'} <span className="meta">{web.host}</span>
      </a>
    );
  }
  const name = words || src?.split('/').pop() || 'Image';
  if (!local || found?.src !== local) return <Named name={name} title={src} />;
  return found.path ? <Embedded path={found.path} label={name} {...size} onMissing={onMissing} /> : <Named name={name} title={local} missing="address" />;
}

/** `[[Note]]`, or `![[file]]`: a file is set in, a note's a link to it. */
function NoteLink({ to = '', embed, width, height, children }: { to?: string; embed?: boolean; width?: number; height?: number; children?: ReactNode }) {
  const links = useContext(NoteLinks);
  const missing = links?.missing(to) ?? false;
  const { note } = splitTarget(to);
  const path = embed ? links?.file(note) : undefined;
  const lost = links?.lost;
  const onMissing = useCallback(() => lost?.('name') ?? (() => {}), [lost]);
  // `Release 1.5` may be a note: what it leads to says so, and its ending only when that isn't there.
  const file = path ? !isMarkdown(path) : /\.[A-Za-z0-9]{1,5}$/.test(note) && !isMarkdown(note);
  if (embed && file) {
    return path ? <Embedded path={path} label={note.split('/').pop()!} width={width} height={height} onMissing={onMissing} /> : <Named name={children} title={note} missing={path === null ? 'name' : undefined} />;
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
          <InLink.Provider value={true}>{children}</InLink.Provider>
        </a>
      );
    }
    // An address the app doesn't open (`mailto:`): shown, not followed.
    if (!href || /^[a-z][a-z0-9+.-]*:/i.test(href)) return <span title={href}>{children}</span>;
    return (
      <InnerLink title={href} onFollow={(at) => links?.followPath(href, at)}>
        <InLink.Provider value={true}>{children}</InLink.Provider>
      </InnerLink>
    );
  },
  img: ({ alt, src }) => <MarkdownPicture alt={alt} src={typeof src === 'string' ? src : undefined} />,
  'note-link': NoteLink,
  'note-callout': Callout,
  'note-callout-title': CalloutTitle,
} as Components;

/** By the vault a note is in: the same list each time, or the page is drawn anew. */
const plugins = (vault?: Vault) => [remarkGfm, [remarkNote, { vault }]] as never[];
const remarkPlugins = { none: plugins(), breaks: plugins('breaks'), joined: plugins('joined') };
const rehypePlugins = [[rehypeHighlight, { detect: false, plainText: ['diff'] }]] as never[];

/** The note's text, drawn again only when it changes: its links ask what they need. */
const Body = memo(function Body({ text, vault }: { text: string; vault?: Vault }) {
  return (
    <ReactMarkdown remarkPlugins={remarkPlugins[vault ?? 'none']} rehypePlugins={rehypePlugins} components={components}>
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

/** The lists being made, by thread and folder: who asks meanwhile gets the same. */
const listing = new Map<string, Promise<NoteNames>>();

function list(threadId: string, path: string): Promise<NoteNames> {
  const folder = folderOf(path);
  const key = `${threadId}\n${folder}`;
  const under = listing.get(key);
  if (under) return under;
  const made = (async () => {
    try {
      let names = await window.koda.noteNames({ threadId, path });
      const before = listed.get(threadId);
      // The same files are the same list, and the page isn't drawn again for it.
      if (before?.folder === folder && sameNames(before.names, names)) names = before.names;
      listed.set(threadId, { at: Date.now(), folder, names });
      return names;
    } finally {
      listing.delete(key);
    }
  })();
  listing.set(key, made);
  return made;
}

const sameNames = (a: NoteNames, b: NoteNames) =>
  a.root === b.root && a.all === b.all && a.files.length === b.files.length && a.files.every((file, i) => file === b.files[i]);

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
    if (current.current === folder) setHeld((was) => (was?.folder === folder && was.names === names ? was : { folder, names }));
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
  // At once when they are known: a page drawn without its pictures is too short to go back to its place.
  const known = listed.get(threadId);
  const now = held?.folder === folder ? held : known?.folder === folder ? known : null;
  return [now?.names ?? null, relist];
}

// --- The page ----------------------------------------------------------------

interface Props {
  threadId: string;
  /** The file, by its path in the thread's folder. */
  path: string;
  text: string;
  /** The kind of Obsidian vault it is in, if any. */
  vault?: Vault;
  place: Place;
  /** Go to a file, at a heading of it; whether it opened. */
  onOpen(path: string, heading: string | null): Promise<boolean>;
  /** How far down the page is, told when it goes. */
  onLeave(visit: number, top: number): void;
  /** Told how to open the note's contents; null while it has none. */
  onContents?(open: (() => void) | null): void;
}

/** Sent to the page by what moves it for the user from outside, as Find does. */
export const MOVED = 'koda-moved';
/** What the user does that says the page is where they want it. */
const ACTS = ['wheel', 'pointerdown', 'keydown', 'touchmove', MOVED];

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

/** Says which heading was gone to. */
function land(page: HTMLElement, heading: HTMLElement) {
  for (const el of page.querySelectorAll('.landed')) el.classList.remove('landed');
  // Styled without it once, so that the same one is said again.
  void heading.offsetWidth;
  heading.classList.add('landed');
}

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

export function NoteView({ threadId, path, text, vault, place, onOpen, onLeave, onContents }: Props) {
  const page = useRef<HTMLDivElement>(null);
  const { properties, body } = useMemo(() => noteParts(text), [text]);
  const [names, relist] = useNoteNames(threadId, path, body.includes('[['));
  const [said, setSaid] = useState<{ words: string; left: number; top: number } | null>(null);

  useEffect(() => {
    if (!said) return;
    const timer = setTimeout(() => setSaid(null), SAID_MS);
    return () => clearTimeout(timer);
  }, [said]);

  // Whether the page still goes back to its place as pictures come in. Text
  // read again from disk ends it: a heading may be another one by then.
  const settling = useRef(false);
  const read = useRef(text);
  useLayoutEffect(() => {
    if (read.current !== text) settling.current = false;
    read.current = text;
  }, [text]);

  // To the place asked for once the page is drawn, and its own place told
  // before it goes. The text read again from disk leaves the page where it is.
  const leave = useRef(onLeave);
  leave.current = onLeave;
  useLayoutEffect(() => {
    const el = page.current!;
    setSaid(null);
    const heading = place.heading === null ? null : headingIn(el, place.heading);
    let top: number | null = null;
    if (heading) land(el, heading);
    const settle = () => {
      if (heading) scrollTo(el, heading);
      else el.scrollTop = place.top;
      top = el.scrollTop;
    };
    const scrolled = () => top !== null && el.clientHeight > 0 && (top = el.scrollTop);
    // Pictures still coming in move what is below them, or the page is too
    // short yet for its place: there again with each, until the user does
    // anything or the text changes.
    settling.current = true;
    const drawn = (e: Event) => settling.current && top !== null && el.clientHeight > 0 && (e.target as Element).tagName === 'IMG' && settle();
    const done = () => (settling.current = false);
    el.addEventListener('load', drawn, true);
    for (const act of ACTS) el.addEventListener(act, done, { passive: true });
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
      el.removeEventListener('load', drawn, true);
      for (const act of ACTS) el.removeEventListener(act, done);
      for (const landed of el.querySelectorAll('.landed')) landed.classList.remove('landed');
      if (top !== null) leave.current(place.visit, top);
    };
    // `place` is the visit's: one object as long as it lasts.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [path, place.visit]);

  // One look for every embed whose file isn't there yet.
  const [lostNames, setLostNames] = useState(0);
  const [lostAddresses, setLostAddresses] = useState(0);
  const [looks, setLooks] = useState(0);
  const lost = useCallback((kind: 'name' | 'address') => {
    const count = kind === 'name' ? setLostNames : setLostAddresses;
    count((n) => n + 1);
    return () => count((n) => n - 1);
  }, []);
  useLookAgain(
    lostNames + lostAddresses > 0,
    () => {
      if (lostNames) relist().catch(() => {});
      if (lostAddresses) setLooks((n) => n + 1);
    },
    page,
  );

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
    /** The file a Markdown address names: beside this one, else from the vault's top. */
    const beside = async (note: string): Promise<string | null> => {
      const there = async (file: string | null) => (file !== null && (await window.koda.fileExists({ threadId, path: file })) ? file : null);
      return (await there(besideNote(path, note))) ?? (await there(belowRoot((names ?? (await relist())).root, note)));
    };
    return {
      threadId,
      file: (target) => (names ? (findNote(names, path, target) ?? (names.all ? null : undefined)) : undefined),
      lost,
      looks: 0,
      beside: (href) => beside(splitAddress(href).note),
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
          const found = await beside(note);
          if (found) open(found, heading, at);
          else say(`There is no file “${note}” here.`, at);
        })().catch(() => say("Koda couldn't look for this file.", at));
      },
    };
  }, [names, relist, path, onOpen, threadId, lost]);
  const shownLinks = useMemo(() => ({ ...links, looks }), [links, looks]);

  // A note with a title of its own shows that one.
  const titled = /^\s*#\s/.test(body);
  return (
    // Focusable, for the keys that scroll.
    <div className="note-page" ref={page} tabIndex={0} role="document" aria-label={noteName(path)} data-testid="note-page">
      <NoteContents
        page={page}
        note={`${path}\n${body}`}
        onGo={(heading) => {
          scrollTo(page.current!, heading);
          land(page.current!, heading);
        }}
        onList={onContents}
      />
      <article className="md note">
        {!titled && <h1 className="note-title">{noteName(path)}</h1>}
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
        <Watches threadId={threadId}>
          <NoteLinks.Provider value={shownLinks}>
            {/* Each file's own: what was unfolded in one isn't in the next. */}
            <Body key={path} text={body} vault={vault} />
          </NoteLinks.Provider>
        </Watches>
      </article>
      {said && (
        <div className="note-said" role="status" style={{ left: said.left, top: said.top }}>
          {said.words}
        </div>
      )}
    </div>
  );
}
