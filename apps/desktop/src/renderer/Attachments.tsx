// Attaching to a prompt, as Claude Code's desktop app does: the "+" button
// beside the prompt box ("Add files or photos"), a file dropped on the box,
// an image pasted into it, and `@` with a file of the session's folder. What
// is attached shows as chips above the text, each with a button to take it
// off. The main process hands the page every path it attaches
// (`main/attachments.ts`), so the page never names a file of its own.
import { type ClipboardEvent, type Dispatch, type DragEvent, type KeyboardEvent, type RefObject, type SetStateAction, useEffect, useRef, useState } from 'react';
import { type Attachment, atQuery, type FoundFile, inputFor, type Mentioned, PASTE_TYPES, withMention } from './attach';
import { CloseIcon, FileIcon, FolderIcon, ImageIcon, PlusIcon } from './Icons';
import { MenuButton } from './Menu';

/** Where `@` looks: an open session's folder, or the folder a new session will start in. */
export interface SearchScope {
  sessionId?: string;
  folder?: string | null;
}

/** An `@` word being typed, and what the search found for it. */
interface Search {
  start: number;
  query: string;
  found: FoundFile[];
  selected: number;
}

/** Attachments kept outside the prompt box, as a session's are while it is off screen (`drafts.ts`). */
export interface KeptAttachments {
  attachments: Attachment[];
  mentions: Mentioned[];
  setAttachments: Dispatch<SetStateAction<Attachment[]>>;
  setMentions: Dispatch<SetStateAction<Mentioned[]>>;
}

/** A prompt box's attachments and the handlers that add them; `kept`, where they are kept instead of in the box. */
export function useAttachments(scope: SearchScope, box: RefObject<HTMLTextAreaElement | null>, kept?: KeptAttachments) {
  const [ownAttachments, setOwnAttachments] = useState<Attachment[]>([]);
  const [ownMentions, setOwnMentions] = useState<Mentioned[]>([]);
  const attachments = kept ? kept.attachments : ownAttachments;
  const setAttachments = kept ? kept.setAttachments : setOwnAttachments;
  const mentions = kept ? kept.mentions : ownMentions;
  const setMentions = kept ? kept.setMentions : setOwnMentions;
  const [problem, setProblem] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [search, setSearch] = useState<Search | null>(null);
  // The newest search: an older one's answer that comes later is dropped.
  const asked = useRef(0);
  const boxId = useRef(`prompt-${Math.random().toString(36).slice(2)}`);

  const add = (more: Attachment[]) => {
    setProblem(null);
    setAttachments((now) => [...now, ...more.filter((a) => !now.some((b) => b.path === a.path))]);
  };
  const failed = (e: unknown) => setProblem((e as Error).message.replace(/^(Error invoking remote method '[^']+': )?(Error: )?/, ''));

  const pick = () => void window.koda.pickFiles().then(add, failed);

  const onPaste = (e: ClipboardEvent<HTMLElement>) => {
    const files = Array.from(e.clipboardData.files);
    if (!files.length) return;
    e.preventDefault();
    // A file copied in Finder has a path; an image copied from a page or a
    // screenshot is only its bytes, which the main process saves.
    void window.koda.droppedFiles(files).then(async (found) => {
      const images = files.filter((file) => PASTE_TYPES.includes(file.type));
      if (found.length || !images.length) return add(found);
      const saved = await Promise.all(
        images.map(async (file) => window.koda.pastedImage({ type: file.type, bytes: new Uint8Array(await file.arrayBuffer()) })),
      );
      add(saved);
    }).catch(failed);
  };

  const dropHandlers = {
    onDragOver: (e: DragEvent<HTMLElement>) => {
      if (!e.dataTransfer.types.includes('Files')) return;
      e.preventDefault();
      e.dataTransfer.dropEffect = 'copy';
      setDragging(true);
    },
    onDragLeave: (e: DragEvent<HTMLElement>) => {
      if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDragging(false);
    },
    onDrop: (e: DragEvent<HTMLElement>) => {
      setDragging(false);
      const files = Array.from(e.dataTransfer.files);
      if (!files.length) return;
      e.preventDefault();
      void window.koda.droppedFiles(files).then(add, failed);
    },
  };

  /** Call when the text or the cursor moved: opens, updates or closes the `@` list. */
  const typed = (text: string, cursor: number) => {
    const at = atQuery(text, cursor);
    if (!at || (!scope.sessionId && !scope.folder)) {
      setSearch(null);
      return;
    }
    const ask = ++asked.current;
    setSearch((now) => ({ start: at.start, query: at.query, found: now?.query === at.query ? now.found : [], selected: 0 }));
    void window.koda
      .searchFiles({
        ...(scope.sessionId ? { sessionId: scope.sessionId } : { folder: scope.folder ?? undefined }),
        query: at.query,
        box: boxId.current,
      })
      .then(
        (found) => {
          if (ask === asked.current) setSearch((now) => (now && now.query === at.query ? { ...now, found, selected: 0 } : now));
        },
        () => ask === asked.current && setSearch(null),
      );
  };

  /** Put `file` where its `@` word is; returns the text and where the cursor goes. */
  const choose = (text: string, file: FoundFile): { text: string; cursor: number } | null => {
    if (!search) return null;
    const cursor = box.current?.selectionStart ?? text.length;
    const next = withMention(text, search.start, cursor, file.relative);
    setMentions((now) => [...now.filter((m) => m.path !== file.path), { relative: file.relative, path: file.path }]);
    setSearch(null);
    return next;
  };

  /**
   * The `@` list's keys: arrows move, Enter or Tab picks, Esc closes. Returns
   * the new text when a file was picked, `true` when the key was the list's,
   * and `false` when the prompt box should handle it.
   */
  const listKey = (e: KeyboardEvent<HTMLTextAreaElement>, text: string): { text: string; cursor: number } | boolean => {
    if (!search || !search.found.length) {
      if (search && e.key === 'Escape') {
        setSearch(null);
        return true;
      }
      return false;
    }
    const last = search.found.length - 1;
    switch (e.key) {
      case 'ArrowDown':
        setSearch({ ...search, selected: search.selected >= last ? 0 : search.selected + 1 });
        return true;
      case 'ArrowUp':
        setSearch({ ...search, selected: search.selected <= 0 ? last : search.selected - 1 });
        return true;
      case 'Enter':
      case 'Tab':
        if (e.shiftKey || e.nativeEvent.isComposing) return false;
        return choose(text, search.found[search.selected]) ?? false;
      case 'Escape':
        setSearch(null);
        return true;
      default:
        return false;
    }
  };

  return {
    attachments,
    /** The prompt's input parts for `text`, with what is attached. */
    input: (text: string) => inputFor(text, attachments, mentions),
    /** Whether anything is attached, so an empty text may still go. */
    any: attachments.length > 0,
    remove: (p: string) => setAttachments((now) => now.filter((a) => a.path !== p)),
    /** Take everything off, once the prompt has gone. Returns what it held, to put back if sending fails. */
    clear: () => {
      const held = { attachments, mentions };
      setAttachments([]);
      setMentions([]);
      setSearch(null);
      return held;
    },
    restore: (held: { attachments: Attachment[]; mentions: Mentioned[] }) => {
      setAttachments(held.attachments);
      setMentions(held.mentions);
    },
    problem,
    dragging,
    search,
    pick,
    onPaste,
    dropHandlers,
    typed,
    choose,
    listKey,
    closeSearch: () => setSearch(null),
  };
}

export type Attachments = ReturnType<typeof useAttachments>;

/** The "+" beside the prompt box. */
export function AttachButton({ attach }: { attach: Attachments }) {
  return (
    <MenuButton
      label="Add to the prompt"
      className="menu-button attach-button"
      up
      entries={[{ type: 'item', id: 'files', label: 'Add files or photos', onPick: attach.pick }]}
    >
      <PlusIcon />
    </MenuButton>
  );
}

/** The thumbnails asked for, by path: each image is read once. */
const thumbnails = new Map<string, Promise<string | null>>();

/**
 * A small picture of an attached image, as Claude Code's and Codex's apps
 * show one; the image icon until it comes, or if it can't be read.
 */
export function Thumbnail({ path }: { path: string }) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    let made = thumbnails.get(path);
    if (!made) {
      made = window.koda.thumbnail(path).catch(() => null);
      thumbnails.set(path, made);
    }
    void made.then((got) => live && setUrl(got));
    return () => {
      live = false;
    };
  }, [path]);
  return url ? <img className="chip-thumb" src={url} alt="" data-testid="thumbnail" /> : <ImageIcon />;
}

const kindIcon = (kind: Attachment['kind']) => (kind === 'image' ? <ImageIcon /> : kind === 'folder' ? <FolderIcon /> : <FileIcon />);

/** What is attached, above the text, and why an attachment failed. */
export function AttachmentChips({ attach }: { attach: Attachments }) {
  if (!attach.attachments.length && !attach.problem) return null;
  return (
    <div className="attachments">
      {attach.attachments.length > 0 && (
        <ul className="chips" data-testid="attachments" aria-label="Attached">
          {attach.attachments.map((a) => (
            <li key={a.path} className="chip" title={a.path}>
              {a.kind === 'image' ? <Thumbnail path={a.path} /> : kindIcon(a.kind)}
              <span className="chip-name">{a.name}</span>
              <button className="chip-remove" aria-label={`Remove ${a.name}`} onClick={() => attach.remove(a.path)}>
                <CloseIcon />
              </button>
            </li>
          ))}
        </ul>
      )}
      {attach.problem && <p className="problem">{attach.problem}</p>}
    </div>
  );
}

/** The files `@` found, above the prompt box; a click picks one. */
export function MentionList({ attach, onPick }: { attach: Attachments; onPick(file: FoundFile): void }) {
  const search = attach.search;
  const list = useRef<HTMLUListElement>(null);
  useEffect(() => {
    list.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [search?.selected]);
  if (!search || !search.query) return null;
  return (
    <ul className="mention-list" role="listbox" aria-label="Files" data-testid="mention-list" ref={list}>
      {search.found.length === 0 ? (
        <li className="meta">No files match “{search.query}”</li>
      ) : (
        search.found.map((file, i) => (
          <li
            key={file.path}
            role="option"
            aria-selected={i === search.selected}
            className={i === search.selected ? 'selected' : undefined}
            // Before the box loses focus: a click picks, and the cursor stays.
            onMouseDown={(e) => {
              e.preventDefault();
              onPick(file);
            }}
          >
            {kindIcon(file.kind)}
            <span className="mention-path">{file.relative}</span>
          </li>
        ))
      )}
    </ul>
  );
}
