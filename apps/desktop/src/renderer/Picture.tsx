// Pictures and other files of the thread's folder, in a note (`NoteView`) and
// opened by themselves in Files. A picture is drawn in place, as Claude Code's
// desktop app and Obsidian draw one; a PDF, an Office file or a video is a
// card that opens it in its own app. The window asks the main process for a
// picture's bytes by an address of the app's own (`/picture`), which reads
// inside the thread's folder; the content policy lets it ask nobody else.
import { type ReactNode, type RefObject, type SyntheticEvent, useCallback, useContext, useEffect, useRef, useState } from 'react';
import type { Picture as Answer } from '../main/files';
import { opensOutside } from '../openedFiles';
import { FileIcon, ImageIcon } from './Icons';
import { fileKind } from './noteText';
import { WatchFile, Watches } from './Watch';

/** Every picture's size as last seen, by thread and path: its room is there before it is, and a page comes back to its place. */
const sizes = new Map<string, { width: number; height: number }>();

type Problem = NonNullable<Answer['problem']>;
const PROBLEMS: Record<Problem, string> = {
  missing: "isn't there",
  tooLarge: 'is too large to show',
  unread: "couldn't be shown",
  notPicture: "isn't a picture Koda can show",
};

const FIRST_LOOK_MS = 2_000;
const LAST_LOOK_MS = 60_000;
/**
 * Calls `look` again while `on`: soon, then ever later, and when the window
 * that `at` is in comes back. For a file that isn't there yet, which can't be watched: a model
 * often writes a note before its picture.
 */
export function useLookAgain(on: boolean, look: () => void, at: RefObject<Element | null>): void {
  const latest = useRef(look);
  latest.current = look;
  useEffect(() => {
    // A pane of its own window is drawn from the app's.
    const doc = at.current?.ownerDocument;
    const win = doc?.defaultView;
    if (!on || !doc || !win) return;
    let wait = FIRST_LOOK_MS;
    let timer: ReturnType<typeof setTimeout>;
    const next = () => {
      timer = setTimeout(() => {
        if (doc.visibilityState === 'visible') latest.current();
        wait = Math.min(wait * 2, LAST_LOOK_MS);
        next();
      }, wait);
    };
    next();
    const back = () => latest.current();
    win.addEventListener('focus', back);
    return () => {
      clearTimeout(timer);
      win.removeEventListener('focus', back);
    };
  }, [on, at]);
}

/** What there is at each path now: asked once for a picture shown many times. */
const asked = new Map<string, Promise<Answer>>();
function ask(threadId: string, path: string): Promise<Answer> {
  const key = `${threadId}\n${path}`;
  let answer = asked.get(key);
  if (!answer) {
    answer = window.koda.picture({ threadId, path }).catch((): Answer => ({ version: null, problem: 'unread' }));
    asked.set(key, answer);
    void answer.then(() => asked.delete(key));
  }
  return answer;
}

interface PictureProps {
  threadId: string;
  path: string;
  /** What it shows, in words. */
  label: string;
  width?: number;
  height?: number;
  /** The words of a link: a click follows it. */
  inLink?: boolean;
  /** What to offer beside why it can't be shown. */
  instead?: ReactNode;
  /** Called while no file is at the path, which may have moved; the answer when it is over. */
  onMissing?(): () => void;
}

/** A picture of the thread's folder. A click shows it as large as the window has room for. */
export function Picture({ threadId, path, label, width, height, inLink, instead, onMissing }: PictureProps) {
  const key = `${threadId}\n${path}`;
  const [found, setFound] = useState<{ key: string; answer: Answer } | null>(null);
  // The state that didn't come or couldn't be drawn, though it is a picture.
  const [failed, setFailed] = useState<string | null>(null);
  const [, resized] = useState(0);
  // Only near the part on screen is it held: a note can have many, and large ones.
  const [near, setNear] = useState(false);
  const [large, setLarge] = useState(false);
  const place = useRef<HTMLSpanElement>(null);
  const watchFile = useContext(WatchFile);
  const { version, problem: said } = found?.key === key ? found.answer : ({ version: null } as Answer);
  const problem: Problem | undefined = said ?? (version !== null && failed === version ? 'unread' : undefined);
  const address = version === null ? null : new URL(`/picture?${new URLSearchParams({ thread: threadId, path, v: version })}`, location.href).href;

  const look = useCallback(() => {
    ask(threadId, path).then((answer) =>
      setFound((was) => (was?.key === key && was.answer.version === answer.version && was.answer.problem === answer.problem ? was : { key, answer })),
    );
  }, [threadId, path, key]);
  useEffect(() => {
    const el = place.current;
    if (!el) return;
    const seen = new IntersectionObserver((entries) => setNear(entries.at(-1)!.isIntersecting), { root: el.closest('.note-page'), rootMargin: '1200px 0px' });
    seen.observe(el);
    return () => seen.disconnect();
  }, []);
  useEffect(() => {
    if (near) look();
  }, [near, look]);
  const there = version !== null;
  useEffect(() => (near && there ? watchFile(path, look) : undefined), [near, there, watchFile, path, look]);
  useLookAgain(
    near && (problem === 'missing' || problem === 'unread'),
    () => {
      look();
      if (failed === null || failed !== version) return;
      // Out of sight, so that the text stays put: drawn once it comes.
      const again = new Image();
      again.onload = () => setFailed((was) => (was === failed ? null : was));
      again.src = address!;
    },
    place,
  );

  useEffect(() => (problem === 'missing' ? onMissing?.() : undefined), [problem, onMissing]);

  const size = sizes.get(key);
  const loaded = (e: SyntheticEvent<HTMLImageElement>) => {
    const { naturalWidth, naturalHeight } = e.currentTarget;
    if (size?.width === naturalWidth && size.height === naturalHeight) return;
    sizes.set(key, { width: naturalWidth, height: naturalHeight });
    resized((n) => n + 1);
  };
  const src = problem ? null : address;
  // Gone while it was shown large: not shown again by itself when it is back.
  useEffect(() => {
    if (!src) setLarge(false);
  }, [src]);
  const image = src && near && (
    <img
      // A new one for a changed picture, whose size is its own.
      key={src}
      src={src}
      alt={label}
      width={width ?? size?.width}
      height={height ?? (width ? undefined : size?.height)}
      // The shape asked for, also where the text is narrower.
      style={width && height ? { aspectRatio: `${width} / ${height}` } : undefined}
      onLoad={loaded}
      onError={() => setFailed(version)}
    />
  );
  const room = <span className="picture-room" style={size && { width: width ?? size.width, aspectRatio: `${size.width} / ${size.height}` }} />;
  return (
    <span ref={place} className="picture">
      {problem ? (
        <>
          <span className="note-embed missing" title={path}>
            <ImageIcon size={16} />
            {label} {PROBLEMS[problem]}
          </span>
          {instead}
        </>
      ) : inLink || !image ? (
        image || room
      ) : (
        <button title={label} aria-label={`${label}, larger`} onClick={() => setLarge(true)}>
          {image}
        </button>
      )}
      {large && src && <Large src={src} label={label} onClose={() => setLarge(false)} />}
    </span>
  );
}

/** A picture over the window; Esc or a click puts it away. */
function Large({ src, label, onClose }: { src: string; label: string; onClose(): void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => dialog.current?.showModal(), []);
  return (
    <dialog
      ref={dialog}
      // In so many words: what is under it gives up Esc and Enter by them.
      role="dialog"
      className="picture-large"
      aria-label={label}
      onClose={onClose}
      onClick={(e) => {
        // Not one on the callout or the row it stands in.
        e.preventDefault();
        e.stopPropagation();
        dialog.current?.close();
      }}
    >
      <img src={src} alt={label} />
    </dialog>
  );
}

/** Opens a file in its own app, or shows it in Finder; what went wrong, for the caller to say. */
function useOpenOutside(threadId: string, path: string): [() => void, string | null] {
  const [problem, setProblem] = useState<string | null>(null);
  const open = useCallback(() => {
    setProblem(null);
    window.koda.openOutside({ threadId, path }).then(
      () => {},
      () => setProblem("Koda couldn't open it"),
    );
  }, [threadId, path]);
  return [open, problem];
}

/** A file that opens outside Koda, in a note: its name and what it is. */
export function FileCard({ threadId, path, name }: { threadId: string; path: string; name: string }) {
  const [open, problem] = useOpenOutside(threadId, path);
  return (
    <button className="file-card" title={`${opensOutside(path) ? 'Open' : 'Show in Finder:'} ${path}`} onClick={open}>
      <FileIcon size={18} />
      <span className="file-card-name">{name}</span>
      <span className="meta">{problem ?? fileKind(path).kind}</span>
    </button>
  );
}

function OpenOutside({ threadId, path }: { threadId: string; path: string }) {
  const [open, problem] = useOpenOutside(threadId, path);
  return (
    <>
      <button onClick={open}>{opensOutside(path) ? 'Open in its app' : 'Show in Finder'}</button>
      {problem && <span className="problem">{problem}.</span>}
    </>
  );
}

/** A file that isn't text, opened in Files: the picture it is, or a way to open it. */
export function OtherFile({ threadId, path, tooLarge }: { threadId: string; path: string; tooLarge: boolean }): ReactNode {
  const name = path.split('/').pop()!;
  const outside = <OpenOutside threadId={threadId} path={path} />;
  if (fileKind(path).picture) {
    return (
      <div className="other-file">
        <Watches threadId={threadId}>
          <Picture threadId={threadId} path={path} label={name} instead={outside} />
        </Watches>
      </div>
    );
  }
  return (
    <div className="files-empty">
      <span className="empty-icon">
        <FileIcon size={31} />
      </span>
      <p>{name}</p>
      <p className="meta">{tooLarge ? 'Too large to open here.' : "Koda can't show this kind of file."}</p>
      {outside}
    </div>
  );
}
