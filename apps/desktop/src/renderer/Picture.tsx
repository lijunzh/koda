// Pictures and other files of the thread's folder, in a note (`NoteView`) and
// opened by themselves in Files. A picture is drawn in place, as Claude Code's
// desktop app and Obsidian draw one; a PDF, an Office file or a video is a
// card that opens it in its own app. The page's content policy loads nothing
// but what the main process hands it, which reads inside the thread's folder.
import { type ReactNode, useCallback, useEffect, useRef, useState } from 'react';
import type { Picture as Answer } from '../main/files';
import { opensOutside } from '../openedFiles';
import { FileIcon, ImageIcon } from './Icons';
import { fileKind } from './noteText';

type Drawn = { url: string; width: number; height: number };

/** How long a picture is taken as it is: drawn again after it, it is read again. */
const FRESH_MS = 5_000;
/** The pictures kept, by thread and path, the one used last at the end. */
const kept = new Map<string, { at: number; url: string }>();
const MAX_KEPT = 80_000_000;
/** Every picture's size as last seen: its room is there before it is, and a page comes back to its place. */
const sizes = new Map<string, { width: number; height: number }>();

function keep(key: string, url: string) {
  kept.delete(key);
  kept.set(key, { at: Date.now(), url });
  let room = 0;
  for (const { url } of kept.values()) room += url.length;
  for (const [old, { url }] of kept) {
    if (room <= MAX_KEPT || old === key) break;
    room -= url.length;
    kept.delete(old);
  }
}

const PROBLEMS: Record<Extract<Answer, { problem: string }>['problem'], string> = {
  missing: "isn't there",
  tooLarge: 'is too large to show',
  notPicture: "isn't a picture Koda can show",
};

interface PictureProps {
  threadId: string;
  path: string;
  /** What it shows, in words. */
  label: string;
  width?: number;
  height?: number;
}

/** A picture of the thread's folder. A click shows it as large as the window has room for. */
export function Picture({ threadId, path, label, width, height }: PictureProps) {
  const key = `${threadId}\n${path}`;
  const [answer, setAnswer] = useState<{ key: string; url?: string; problem?: string } | null>(null);
  const [near, setNear] = useState(false);
  const [large, setLarge] = useState(false);
  const room = useRef<HTMLButtonElement>(null);
  const shown = answer?.key === key ? answer : null;
  const url = shown?.url ?? kept.get(key)?.url;

  // Read once it is about to be seen: a note can hold many.
  useEffect(() => {
    const el = room.current;
    if (!el || near) return;
    const seen = new IntersectionObserver((entries) => entries.some((e) => e.isIntersecting) && setNear(true), {
      root: el.closest('.note-page'),
      rootMargin: '1200px 0px',
    });
    seen.observe(el);
    return () => seen.disconnect();
  }, [near]);
  useEffect(() => {
    if (!near) return;
    const have = kept.get(key);
    if (have && Date.now() - have.at < FRESH_MS) return;
    let current = true;
    window.koda.picture({ threadId, path }).then(
      (read) => {
        if ('url' in read) keep(key, read.url);
        else kept.delete(key);
        if (current) setAnswer({ key, ...read });
      },
      () => current && setAnswer({ key, problem: 'missing' }),
    );
    return () => {
      current = false;
    };
  }, [near, key, threadId, path]);

  if (shown?.problem) {
    return (
      <span className="note-embed missing" title={path}>
        <ImageIcon size={16} />
        {label} {PROBLEMS[shown.problem as keyof typeof PROBLEMS] ?? PROBLEMS.missing}
      </span>
    );
  }
  const size = sizes.get(key);
  return (
    <>
      <button ref={room} className="picture" title={label} aria-label={`${label}, larger`} disabled={!url} onClick={() => setLarge(true)}>
        {url ? (
          <img
            src={url}
            alt={label}
            width={width ?? size?.width}
            height={height ?? (width ? undefined : size?.height)}
            style={height ? { height } : undefined}
            onLoad={(e) => sizes.set(key, { width: e.currentTarget.naturalWidth, height: e.currentTarget.naturalHeight })}
            onError={() => setAnswer({ key, problem: 'notPicture' })}
          />
        ) : (
          <span className="picture-room" style={size && { width: width ?? size.width, aspectRatio: `${size.width} / ${size.height}` }} />
        )}
      </button>
      {large && url && <Large url={url} label={label} onClose={() => setLarge(false)} />}
    </>
  );
}

/** A picture over the window; Esc or a click puts it away. */
function Large({ url, label, onClose }: { url: string; label: string; onClose(): void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => dialog.current?.showModal(), []);
  return (
    <dialog ref={dialog} className="picture-large" aria-label={label} onClose={onClose} onClick={() => dialog.current?.close()}>
      <img src={url} alt={label} />
    </dialog>
  );
}

/** Opens a file in its own app; what went wrong, for the caller to say. */
export function useOpenOutside(threadId: string, path: string): [() => void, string | null] {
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

/** A file that isn't text, opened in Files: the picture it is, or a way to open it. */
export function OtherFile({ threadId, path, tooLarge }: { threadId: string; path: string; tooLarge: boolean }): ReactNode {
  const [open, problem] = useOpenOutside(threadId, path);
  const name = path.split('/').pop()!;
  if (fileKind(path).picture) {
    return (
      <div className="other-file">
        <Picture threadId={threadId} path={path} label={name} />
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
      <button onClick={open}>{opensOutside(path) ? 'Open in its app' : 'Show in Finder'}</button>
      {problem && <p className="problem">{problem}.</p>}
    </div>
  );
}
