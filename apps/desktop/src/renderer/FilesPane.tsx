// The Files pane, as Claude Code's desktop app has one (as of
// 2026-11-29): the thread's folder as a tree at the right,
// with "Filter, or ? to search" over it, and the file picked open beside
// it ("Open files appear here" until one is). Its "⋯" has Claude's Go to
// file or search (Cmd+P), Show file tree (Shift+Cmd+Y), Collapse all
// folders, Word wrap, Auto save and Tab size.
//
// The editor is CodeMirror, as Claude's is, with code in colour
// (`CodeEditor`). Saving goes
// through the main process, inside the thread's folder only, to Koda's
// server (`fs/writeFile`, as Codex's). The folders shown and the file open
// are watched (`fs/watch`, as Codex's), so what the model or a command
// changes shows at once: a folder lists again, and the open file reloads
// unless it has edits not saved. Then, as Claude's, the pane warns that it
// changed on disk and the user chooses to save the edits over that version
// or discard them; nothing saves over it before that, auto save included
// (a save goes only while the file is what the edits were made against).
// Opening another file saves what auto save holds first.
//
// A Markdown file opens as a page to read (`NoteView`), with a switch to its
// source, as Claude's does; its links lead to the other notes, so the pane
// goes back and forward over the files opened, as Obsidian does.
//
// The open file, its edits and the folders open are the thread's, kept
// while another thread is on screen (`kept.ts`), as Claude Code's panes
// are each thread's own: the pane drawn again shows them as they were,
// and a save waiting on auto save goes once, whether or not a pane is drawn.
// Edits that aren't on disk are stored for the app's next start, too.
import { type ReactNode, useCallback, useEffect, useRef, useState } from 'react';
import { draftOf } from './drafts';
import { keptByThread } from './kept';
import { onPaneEnd } from './sidePanels';
import type { FoundFile } from './bridge';
import type { EditorView } from '@codemirror/view';
import { CodeEditor } from './CodeEditor';
import { OpenCommented } from './CommentLayer';
import { FileFind } from './FileFind';
import { ArrowLeftIcon, ArrowRightIcon, ChevronDownIcon, ChevronRightIcon, CodeIcon, CollapseAllIcon, EyeIcon, FileIcon, FolderIcon, ListIcon, MoreIcon, SearchIcon } from './Icons';
import { type Entry, MenuButton } from './Menu';
import { NoteBoundary, NoteView, type Place } from './NoteView';
import type { Vault } from '../main/files';
import { isMarkdown } from '../openedFiles';
import { OtherFile } from './Picture';
import { storedByThread } from './stored';
import { Watch } from './Watch';

type Item = { name: string; path: string; kind: 'dir' | 'file' };

export interface FilesPrefs {
  tree: boolean;
  wrap: boolean;
  autoSave: boolean;
  tabSize: number;
}

const PREFS_KEY = 'koda.files';
/** Claude's, from its menu: the tree shown, wrapped, saved as you type, tabs of 4. */
export const DEFAULT_FILES: FilesPrefs = { tree: true, wrap: true, autoSave: true, tabSize: 4 };

export function loadFilesPrefs(storage: Pick<Storage, 'getItem'>): FilesPrefs {
  try {
    const s = JSON.parse(storage.getItem(PREFS_KEY) ?? '{}') as Partial<FilesPrefs>;
    return {
      tree: s.tree !== false,
      wrap: s.wrap !== false,
      autoSave: s.autoSave !== false,
      tabSize: [2, 4, 8].includes(s.tabSize ?? 0) ? s.tabSize! : 4,
    };
  } catch {
    return DEFAULT_FILES;
  }
}

/** The loaded entries a filter keeps: those whose name has the text, and the folders on the way to them. */
export function filterTree(children: ReadonlyMap<string, Item[]>, text: string): Set<string> {
  const keep = new Set<string>();
  const needle = text.toLowerCase();
  for (const items of children.values()) {
    for (const item of items) {
      if (!item.name.toLowerCase().includes(needle)) continue;
      keep.add(item.path);
      const parts = item.path.split('/');
      for (let i = 1; i < parts.length; i++) keep.add(parts.slice(0, i).join('/'));
    }
  }
  return keep;
}

/** A file read, as the editor holds it. */
const inEditor = (file: OpenFile): OpenFile => ({ ...file, text: editorText(file.text) });

/** How long typing rests before an auto save. */
const SAVE_AFTER_MS = 800;

type OpenFile = { path: string; text: string; readOnly: 'binary' | 'tooLarge' | null; vault?: Vault };

/** Text with its lines ended as the editor's are, by `\n` alone. */
const editorText = (text: string) => text.replace(/\r\n?/g, '\n');

/** The editor's `text` with its lines ended as `disk`'s all are: a save changes no line that wasn't edited. */
export function withLineEnds(text: string, disk: string | null): string {
  const crlf = disk?.includes('\n') && !/(^|[^\r])\n/.test(disk);
  return crlf ? text.replaceAll('\n', '\r\n') : text;
}

/** A thread's Files pane, kept while it isn't drawn. */
export interface FilesView {
  file: OpenFile | null;
  /** The file's text on disk as last read or saved: what edits not saved are against. */
  base: string | null;
  saved: 'saved' | 'unsaved' | 'saving' | string;
  /** The open file changed on disk while it had edits not saved. */
  stale: boolean;
  /** What was picked while the open file has edits that auto save is off for: the user saves or discards them first. */
  leaving: Going | null;
  expanded: ReadonlySet<string>;
  /** Markdown shows as it is written, not as a page: the switch, until it is turned back. */
  source: boolean;
  /** The files opened, for Back and Forward, and which of them is open. */
  visits: readonly Visit[];
  at: number;
}

/** One stop on the way through the files, and how far down its page was. */
interface Visit extends Place {
  path: string;
}

/** A file to open: at a heading, or again as the visit `to`, by Back or Forward. */
interface Going {
  path: string;
  heading?: string | null;
  to?: number;
}

const NO_VIEW: FilesView = { file: null, base: null, saved: 'saved', stale: false, leaving: null, expanded: new Set(), source: false, visits: [], at: -1 };

/** Back goes this many files at most. */
const MAX_VISITS = 100;
let nextVisit = 1;

/** `view` once `going` has opened: a visit gone back to, or a new one after the open one, as a browser's. */
export function visited(view: FilesView, { path, heading = null, to }: Going): Pick<FilesView, 'visits' | 'at'> {
  const at = to === undefined ? -1 : view.visits.findIndex((v) => v.visit === to);
  if (at >= 0) return { visits: view.visits, at };
  // The open file picked again stays where it is.
  if (view.visits[view.at]?.path === path && !heading) return { visits: view.visits, at: view.at };
  const visits = [...view.visits.slice(0, view.at + 1), { path, heading, visit: nextVisit++, top: 0 }].slice(-MAX_VISITS);
  return { visits, at: visits.length - 1 };
}

/** What is stored for the app's next start: a file with edits that aren't on disk, and nothing of another. */
export function editsToStore(view: FilesView): FilesView | null {
  return view.file && !view.file.readOnly && view.saved !== 'saved' ? { ...NO_VIEW, file: view.file, base: view.base, saved: 'unsaved' } : null;
}

/** A stored view, one by an app from before it had all of these too: at its file, the one place it has been. */
export function restored(stored: Partial<FilesView>): FilesView {
  const view = { ...NO_VIEW, ...stored, leaving: null, expanded: NO_VIEW.expanded, visits: [], at: -1 };
  return view.file ? { ...view, ...visited(view, { path: view.file.path }) } : view;
}

/** The edits' part of the page's storage, which the drafts need too. */
const EDITS_ROOM = 3_000_000;
const storedEdits = storedByThread('koda.edits', editsToStore, undefined, EDITS_ROOM);
export const keptFiles = keptByThread<FilesView>(NO_VIEW, {
  save: storedEdits.save,
  // A set isn't stored as one.
  load: () => storedEdits.load().map(([id, view]) => [id, restored(view)]),
});
/** Each thread's auto save, waiting: one per thread, so a pane drawn again doesn't save twice. */
const saving = new Map<string, { timer: ReturnType<typeof setTimeout>; path: string; text: string }>();
/** Each thread's save being written. */
const writing = new Map<string, Promise<boolean>>();

function cancelSave(threadId: string) {
  const held = saving.get(threadId);
  if (held) clearTimeout(held.timer);
  saving.delete(threadId);
}

/**
 * The text on disk of `path` in thread `threadId`'s folder, which is what
 * Koda reads: edits that auto save holds are written first. Its lines end as
 * the editor's do.
 */
export async function fileText(threadId: string, path: string): Promise<string> {
  if (keptFiles.get(threadId).file?.path === path) await flushSave(threadId, loadFilesPrefs(localStorage).autoSave);
  const { text } = await window.koda.fileRead({ threadId, path });
  return editorText(text);
}

/** Auto save: `text` goes to `path` once typing rests, unless more comes first. */
export function saveLater(threadId: string, path: string, text: string): void {
  cancelSave(threadId);
  const timer = setTimeout(() => {
    saving.delete(threadId);
    void saveFile(threadId, path, text);
  }, SAVE_AFTER_MS);
  saving.set(threadId, { timer, path, text });
}

/**
 * Before the pane opens another file: with auto save on, the open file's
 * edits are written now, not when typing would have rested, after a save
 * under way. False when they can't be (the disk changed under them, or the
 * write failed): the file stays open, with the warning or the error. With
 * auto save off nothing is written: the pane asks about edits not saved.
 */
export async function flushSave(threadId: string, autoSave: boolean): Promise<boolean> {
  cancelSave(threadId);
  await writing.get(threadId);
  const v = keptFiles.get(threadId);
  if (!autoSave || !v.file || v.file.readOnly || v.saved === 'saved') return true;
  if (v.stale) return false;
  return saveFile(threadId, v.file.path, v.file.text);
}

/** Each thread's last file asked for, until it is open: Back pressed again goes on from there. */
const asks = new Map<string, { ask: number; to: number | undefined }>();
/** The ask whose file is open: one that took longer to read doesn't open over a later one. */
const opened = new Map<string, number>();
/** The threads that went while a file was read for them: nothing is kept for one again. */
const gone = new Set<string>();
/** How often what is typed during a save is saved again before the pane asks. */
const MAX_FLUSHES = 20;
let nextAsk = 1;
/** What was asked for from outside that the pane has opened, by thread: drawn again, it doesn't once more. */
const answered = new Map<string, number>();

const unquoted = (e: Error) => e.message.replace(/^(Error invoking remote method '[^']+': )?(Error: )?/, '');

/**
 * Save `text` to `path` in thread `threadId`'s folder, if the file there is
 * still the text the edits were made against: else the pane warns that it
 * changed on disk, and no save goes until the user chooses. `over` is the
 * warning's Save, over what is there. What the thread's pane shows says so
 * if the file is still the one open there; edits made while it saved stay
 * unsaved, for the save after. Whether it was written.
 */
export function saveFile(threadId: string, path: string, text: string, { over = false } = {}): Promise<boolean> {
  const write = (async () => {
    const mine = (change: (v: FilesView) => FilesView) =>
      keptFiles.set(threadId, (v) => (v.file?.path === path ? change(v) : v));
    const shown = keptFiles.get(threadId);
    const open = shown.file?.path === path;
    if (open && shown.stale && !over) return false;
    // A tab closed with a save waiting: it goes, as before.
    const base = open && !over && shown.base !== null ? { base: shown.base } : {};
    const written = open ? withLineEnds(text, shown.base) : text;
    mine((v) => ({ ...v, saved: 'saving' }));
    try {
      if (!(await window.koda.fileWrite({ threadId, path, text: written, ...base }))) {
        mine((v) => ({ ...v, stale: true, saved: 'unsaved' }));
        return false;
      }
      // What's on disk is now these edits.
      mine((v) => ({ ...v, base: written, stale: false, saved: v.file!.text === text ? 'saved' : 'unsaved' }));
      return true;
    } catch (e) {
      mine((v) => ({ ...v, saved: `Not saved: ${unquoted(e as Error)}` }));
      return false;
    }
  })();
  writing.set(threadId, write);
  void write.finally(() => writing.get(threadId) === write && writing.delete(threadId));
  return write;
}

/**
 * Open a file in thread `threadId`'s pane. The open file's edits are written
 * first, also those typed while the next is read; if they can't be, or auto
 * save is off, that file stays open with the warning, the error or the
 * question. `discard` is the warning's Discard: the edits made so far go, the
 * disk's text comes. `opened` also when a later ask has opened its file since.
 */
export async function openFile(
  threadId: string,
  going: Going,
  { autoSave, discard = false }: { autoSave: boolean; discard?: boolean },
): Promise<{ opened: boolean; error?: string }> {
  const { path, heading, to } = going;
  const ask = nextAsk++;
  asks.set(threadId, { ask, to });
  gone.delete(threadId);
  const over = () => (opened.get(threadId) ?? 0) > ask;
  // A heading is a place on the page, not in the source.
  const arrive = (v: FilesView) => ({ source: heading ? false : v.source, ...visited(v, going) });
  /** Whether the open file may go; else what is to be answered. */
  const leave = async (): Promise<{ opened: boolean } | null> => {
    let now: FilesView;
    // Typed while it was written: written too, as long as someone types slower than that.
    for (let i = 0; ; i++) {
      if (!(await flushSave(threadId, autoSave))) return { opened: false };
      now = keptFiles.get(threadId);
      if (!autoSave || now.saved === 'saved' || now.stale || i === MAX_FLUSHES) break;
    }
    if (!now.file || now.saved === 'saved' || now.file.readOnly) return null;
    // Its own path picked again: it is open, and this another place in it.
    if (now.file.path === path) {
      keptFiles.set(threadId, (v) => ({ ...v, ...arrive(v) }));
      return { opened: true };
    }
    if (!now.stale) keptFiles.set(threadId, (v) => ({ ...v, leaving: going }));
    return { opened: false };
  };
  try {
    const before = keptFiles.get(threadId);
    if (discard) cancelSave(threadId);
    else {
      const stays = await leave();
      if (stays) return stays;
    }
    const base = keptFiles.get(threadId).base;
    let read: OpenFile;
    try {
      read = await window.koda.fileRead({ threadId, path });
    } catch (e) {
      const error = unquoted(e as Error);
      // Gone since: Back and Forward pass it by.
      if (to !== undefined && /ENOENT/.test(error)) {
        keptFiles.set(threadId, (v) => {
          const lost = v.visits.findIndex((o) => o.visit === to);
          return lost < 0 || lost === v.at ? v : { ...v, visits: v.visits.filter((_, i) => i !== lost), at: lost < v.at ? v.at - 1 : v.at };
        });
      }
      return over() ? { opened: true } : { opened: false, error };
    }
    if (over()) return { opened: true };
    if (gone.has(threadId)) return { opened: false };
    // Typed while it was read. After Discard, only what came after it.
    if (!discard || keptFiles.get(threadId).file?.text !== before.file?.text) {
      const stays = await leave();
      if (stays) return stays;
      if (over()) return { opened: true };
    }
    opened.set(threadId, ask);
    // Its text is saved or let go: a save still waiting would go over whatever is there by then.
    cancelSave(threadId);
    keptFiles.set(threadId, (v) => {
      // The open file, written meanwhile: what was read is from before that.
      if (!discard && v.file?.path === path && v.base !== base) return { ...v, ...arrive(v) };
      return { ...v, file: inEditor(read), base: read.text, saved: 'saved', stale: false, leaving: null, ...arrive(v) };
    });
    return { opened: true };
  } finally {
    if (asks.get(threadId)?.ask === ask) asks.delete(threadId);
  }
}

/** What Back (-1) or Forward (1) opens; pressed twice, on from where the first is going. */
export function stepTo(threadId: string, step: number): (Going & { to: number }) | null {
  const { visits, at } = keptFiles.get(threadId);
  const going = asks.get(threadId)?.to;
  const from = going === undefined ? at : visits.findIndex((v) => v.visit === going);
  const next = visits[from + step];
  return next ? { path: next.path, to: next.visit } : null;
}

onPaneEnd('files', {
  // Closing the tab lets the open file go. A save already waiting goes first,
  // while the file's line ends are known. Edits that aren't on disk stay, for
  // when the tab opens again: auto save is off, or the write failed.
  closed: (id) => {
    answered.delete(id);
    const held = saving.get(id);
    const letGo = () => keptFiles.get(id).saved === 'saved' && keptFiles.drop(id);
    if (held) {
      cancelSave(id);
      const save = () => {
        // The thread may go while it waits.
        if (keptFiles.get(id).file?.path === held.path) void saveFile(id, held.path, held.text).then(letGo);
      };
      // After one under way, whose text is then what these edits are against.
      const before = writing.get(id);
      if (before) void before.then(save);
      else save();
    } else letGo();
  },
  // The thread went: nothing more is written into its folder.
  forgotten: (id) => {
    cancelSave(id);
    answered.delete(id);
    asks.delete(id);
    opened.delete(id);
    gone.add(id);
  },
});

interface Props {
  threadId: string;
  /** A file to open, by its path in the thread's folder; `at` tells two asks apart. */
  openPath?: { path: string; heading?: string | null; at: number } | null;
  /** Whether its lines can be commented on: the thread has a prompt box to send from. */
  comments?: boolean;
}

export function FilesPane({ threadId, openPath, comments }: Props) {
  const [prefs, setPrefs] = useState<FilesPrefs>(() => loadFilesPrefs(localStorage));
  // Each folder's entries, by its path ('' is the thread's folder), as loaded.
  const [children, setChildren] = useState<ReadonlyMap<string, Item[]>>(new Map());
  // The open file, its edits and the folders open: the thread's (`kept.ts`).
  const [view, setView] = keptFiles.use(threadId);
  const { file, saved, stale, leaving, expanded, source, visits, at } = view;
  const visit = visits[at];
  const page = Boolean(file && !file.readOnly && isMarkdown(file.path) && visit?.path === file.path);
  /** The Markdown file whose source was shown last. */
  const edited = useRef<string | null>(null);
  if (page && source) edited.current = file!.path;
  const setExpanded = (change: (now: ReadonlySet<string>) => ReadonlySet<string>) =>
    setView((v) => ({ ...v, expanded: change(v.expanded) }));
  const [filter, setFilter] = useState('');
  const [found, setFound] = useState<FoundFile[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const filterBox = useRef<HTMLInputElement>(null);
  // Find in the open file: open from its first Cmd+F, and told each one after.
  const [finding, setFinding] = useState<number | null>(null);
  const canFind = Boolean(file && !file.readOnly);
  const find = () => setFinding((n) => (n ?? 0) + 1);
  // A picture opened: the next text doesn't bring the bar back by itself.
  useEffect(() => {
    if (!canFind) setFinding(null);
  }, [canFind]);
  const [editor, setEditor] = useState<EditorView | null>(null);
  const shownFile = useRef<HTMLDivElement>(null);
  const [contents, setContents] = useState<(() => void) | null>(null);
  const onContents = useCallback((open: (() => void) | null) => setContents(() => open), []);

  const change = (next: Partial<FilesPrefs>) =>
    setPrefs((now) => {
      const merged = { ...now, ...next };
      try {
        localStorage.setItem(PREFS_KEY, JSON.stringify(merged));
      } catch {
        // held until the app closes
      }
      return merged;
    });

  const load = useCallback(
    (dir: string) =>
      window.koda.filesList({ threadId, dir }).then(
        (items) => setChildren((now) => new Map(now).set(dir, items)),
        (e: Error) => setError(e.message.replace(/^(Error invoking remote method '[^']+': )?(Error: )?/, '')),
      ),
    [threadId],
  );

  // The folder's top and the folders open, and again when the window comes
  // back (files change elsewhere). Drawn again, the pane reads the open file
  // too: one without edits shows what is on disk now, and one with edits
  // says so if the disk changed while no pane watched it.
  useEffect(() => {
    void load('');
    const now = keptFiles.get(threadId);
    for (const dir of now.expanded) void load(dir);
    const path = now.file?.path;
    if (!path || now.file!.readOnly) return;
    void window.koda.fileRead({ threadId, path }).then(
      (opened) => {
        setView((v) => {
          if (v.file?.path !== path) return v;
          if (v.saved === 'saved') return v.base === opened.text && v.file.vault === opened.vault ? v : { ...v, file: inEditor(opened), base: opened.text };
          // Written after all, as the app closed.
          if (editorText(opened.text) === v.file.text) return { ...v, base: opened.text, saved: 'saved', stale: false };
          return opened.text === v.base ? v : { ...v, stale: true };
        });
        // Edits from before the app was closed, which auto save would have written.
        const { file, saved, stale } = keptFiles.get(threadId);
        if (prefs.autoSave && file?.path === path && saved === 'unsaved' && !stale && !saving.has(threadId)) saveLater(threadId, path, file.text);
      },
      () => {},
    );
    // Once a drawing: `setView` is the thread's.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [load]);
  useEffect(() => {
    const again = () => {
      void load('');
      for (const dir of expanded) void load(dir);
    };
    window.addEventListener('focus', again);
    return () => window.removeEventListener('focus', again);
  }, [load, expanded]);

  // "?" searches the whole folder, as Claude's filter does; anything else narrows the tree.
  useEffect(() => {
    if (!filter.startsWith('?')) {
      setFound(null);
      return;
    }
    const query = filter.slice(1).trim();
    if (!query) {
      setFound([]);
      return;
    }
    let current = true;
    void window.koda.searchFiles({ threadId, query }).then(
      (files) => current && setFound(files),
      () => current && setFound([]),
    );
    return () => {
      current = false;
    };
  }, [filter, threadId]);

  const save = useCallback(
    (path: string, text: string, over = false) => saveFile(threadId, path, text, { over }),
    [threadId],
  );

  // Asked from elsewhere, as the Environment card's Instructions.
  const drawn = useRef(false);
  useEffect(() => {
    // A comment opened from the prompt box may have brought the pane up: its
    // file is the one to show, not what was asked for before.
    const commented = drawn.current ? null : draftOf(threadId).commenting;
    drawn.current = true;
    if (!openPath || answered.get(threadId) === openPath.at) return;
    answered.set(threadId, openPath.at);
    if (!(commented && 'path' in commented)) void open(openPath.path, { heading: openPath.heading });
    // `open` reads only the thread, the path and auto save.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [openPath]);

  const open = async (path: string, { discard, ...where }: Omit<Going, 'path'> & { discard?: boolean } = {}) => {
    setError(null);
    const { opened, error } = await openFile(threadId, { path, ...where }, { autoSave: prefs.autoSave, discard });
    // What a pick before this one said goes with it.
    setError(error ?? null);
    return opened;
  };

  const go = (step: number) => {
    const next = stepTo(threadId, step);
    if (next) void open(next.path, next);
  };
  const follow = useRef(open);
  follow.current = open;
  const openLink = useCallback((path: string, heading: string | null) => follow.current(path, { heading }), []);
  /** Where a page was left, for coming back to it. */
  const leftAt = useCallback(
    (visit: number, top: number) =>
      setView((v) => (v.visits.some((o) => o.visit === visit && o.top !== top) ? { ...v, visits: v.visits.map((o) => (o.visit === visit ? { ...o, top, heading: null } : o)) } : v)),
    [setView],
  );

  // The link followed went with its page, or Back has nowhere left to go:
  // the keys stay in the pane, on the page now shown.
  const wasIn = useRef(false);
  useEffect(() => {
    const el = pane.current;
    if (!el) return;
    // Its own window's, which isn't this one once it is popped out.
    const doc = el.ownerDocument;
    const moved = (e: FocusEvent) => (wasIn.current = el.contains(e.target as Node));
    doc.addEventListener('focusin', moved);
    return () => doc.removeEventListener('focusin', moved);
  }, []);
  useEffect(() => {
    const el = pane.current;
    if (!el || !wasIn.current) return;
    const on = el.ownerDocument.activeElement;
    const lost = !on || on === el.ownerDocument.body || (on as HTMLButtonElement).disabled === true;
    if (lost) (el.querySelector<HTMLElement>('.note-page') ?? el).focus({ preventScroll: true });
  }, [visit?.visit]);

  // The open file changed on disk: read it again. Without edits it shows
  // what is there now; with edits they stay, and the pane warns if the disk
  // no longer has the text they were made against. Its own save comes back
  // as a change too, with that text, which leaves it alone.
  const fileChanged = () => {
    if (!file) return;
    const path = file.path;
    void window.koda.fileRead({ threadId, path }).then(
      (opened) => {
        setView((v) => {
          if (v.file?.path !== path) return v;
          if (v.saved !== 'saved') return opened.text === v.base || v.stale ? v : { ...v, stale: true };
          return v.base === opened.text && v.file.readOnly === opened.readOnly && v.file.vault === opened.vault ? v : { ...v, file: inEditor(opened), base: opened.text };
        });
        setError(null);
      },
      (e: Error) => setError(e.message.replace(/^(Error invoking remote method '[^']+': )?(Error: )?/, '')),
    );
  };

  const edit = (text: string) => {
    if (!file) return;
    const path = file.path;
    setView((v) => (v.file?.path === path ? { ...v, file: { ...v.file, text }, saved: 'unsaved', leaving: null } : v));
    // While the pane warns, the edits wait for the user's choice.
    if (prefs.autoSave && !stale) saveLater(threadId, path, text);
    else cancelSave(threadId);
  };

  const toggle = (dir: string) => {
    setExpanded((now) => {
      const next = new Set(now);
      if (next.has(dir)) next.delete(dir);
      else {
        next.add(dir);
        if (!children.has(dir)) void load(dir);
      }
      return next;
    });
  };

  const goTo = () => {
    change({ tree: true });
    setFilter((f) => (f.startsWith('?') ? f : '?'));
    requestAnimationFrame(() => filterBox.current?.focus());
  };

  // Cmd+P: go to a file; Cmd+S saves when auto save is off.
  const pane = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = pane.current;
    if (!el) return;
    const onKey = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.shiftKey) return;
      // Obsidian's keys for back and forward.
      if (e.altKey) {
        if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
        e.preventDefault();
        go(e.key === 'ArrowLeft' ? -1 : 1);
        return;
      }
      // Ctrl+F in the editor on a Mac moves its cursor.
      if (e.key.toLowerCase() === 'f' && canFind && !e.defaultPrevented) {
        e.preventDefault();
        find();
      }
      if (e.key.toLowerCase() === 'p') {
        e.preventDefault();
        goTo();
      }
      if (e.key.toLowerCase() === 's' && file && !file.readOnly) {
        e.preventDefault();
        cancelSave(threadId);
        void save(file.path, file.text);
      }
    };
    el.addEventListener('keydown', onKey);
    return () => el.removeEventListener('keydown', onKey);
  });

  const menu: Entry[] = [
    { type: 'item', id: 'goto', label: 'Go to file or search', hint: '⌘P', onPick: goTo },
    { type: 'item', id: 'find', label: 'Find in file', hint: '⌘F', disabled: !canFind, onPick: find },
    { type: 'item', id: 'contents', label: 'Contents', disabled: !contents, onPick: () => contents?.() },
    { type: 'separator' },
    { type: 'item', id: 'tree', label: 'Show file tree', hint: '⇧⌘Y', checked: prefs.tree, toggle: true, onPick: () => change({ tree: !prefs.tree }) },
    { type: 'item', id: 'collapse', label: 'Collapse all folders', disabled: expanded.size === 0, onPick: () => setExpanded(() => new Set<string>()) },
    { type: 'separator' },
    { type: 'item', id: 'wrap', label: 'Word wrap', checked: prefs.wrap, toggle: true, onPick: () => change({ wrap: !prefs.wrap }) },
    { type: 'item', id: 'save', label: 'Auto save', checked: prefs.autoSave, toggle: true, onPick: () => change({ autoSave: !prefs.autoSave }) },
    {
      type: 'submenu',
      id: 'tab',
      label: 'Tab size',
      detail: String(prefs.tabSize),
      entries: [2, 4, 8].map((n): Entry => ({ type: 'item', id: String(n), label: String(n), checked: prefs.tabSize === n, onPick: () => change({ tabSize: n }) })),
    },
  ];


  // Shift+Cmd+Y shows or hides the tree, in this pane.
  useEffect(() => {
    const el = pane.current;
    if (!el) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === 'y') {
        e.preventDefault();
        change({ tree: !prefs.tree });
      }
    };
    el.addEventListener('keydown', onKey);
    return () => el.removeEventListener('keydown', onKey);
  });

  const keep = filter && !filter.startsWith('?') ? filterTree(children, filter) : null;
  const rows = (dir: string, depth: number): ReactNode[] =>
    (children.get(dir) ?? [])
      .filter((item) => !keep || keep.has(item.path))
      .flatMap((item) => {
        const isOpen = item.kind === 'dir' && (expanded.has(item.path) || Boolean(keep));
        const row = (
          <button
            key={item.path}
            className={file?.path === item.path ? 'tree-row current' : 'tree-row'}
            style={{ paddingLeft: 6 + depth * 12 }}
            title={item.path}
            aria-expanded={item.kind === 'dir' ? isOpen : undefined}
            onClick={() => (item.kind === 'dir' ? toggle(item.path) : void open(item.path))}
          >
            {/* As Claude's tree: a folder is its chevron alone, a file its
                icon in the chevron's place. */}
            <span className="chevron" aria-hidden>
              {item.kind !== 'dir' ? (
                <FileIcon size={18} />
              ) : isOpen ? (
                <ChevronDownIcon size={12} />
              ) : (
                <ChevronRightIcon size={12} />
              )}
            </span>
            <span className="tree-name">{item.name}</span>
          </button>
        );
        return isOpen ? [row, ...rows(item.path, depth + 1)] : [row];
      });

  return (
    <div className="files-pane" data-testid="files-pane" ref={pane} tabIndex={-1}>
      {comments && (
        <OpenCommented
          box={threadId}
          path={file?.path ?? null}
          open={(path) => open(path)}
          // Its lines are the source's.
          onShown={(path) => setView((v) => (v.source || v.file?.path !== path || !isMarkdown(path) ? v : { ...v, source: true }))}
        />
      )}
      <Watch threadId={threadId} path="" onChange={() => void load('')} />
      {[...expanded].map((dir) => (
        <Watch key={dir} threadId={threadId} path={dir} onChange={() => void load(dir)} />
      ))}
      {file && <Watch key={`file:${file.path}`} threadId={threadId} path={file.path} onChange={fileChanged} />}
      {/* Claude's Files toolbar: the open file at its left, Collapse all,
          the tree and "⋯" at its right. */}
      <div className="files-toolbar">
        <button className="icon-button" aria-label="Back" title="Back (⌥⌘←)" disabled={at <= 0} onClick={() => go(-1)}>
          <ArrowLeftIcon />
        </button>
        <button className="icon-button" aria-label="Forward" title="Forward (⌥⌘→)" disabled={at >= visits.length - 1} onClick={() => go(1)}>
          <ArrowRightIcon />
        </button>
        {file ? (
          <>
            <span className="files-path" title={file.path}>
              {file.path}
            </span>
            {stale && (
              // Claude's choice: save the edits over that version, or discard them.
              <span className="meta" data-testid="file-stale">
                Changed on disk.{' '}
                <button className="link" onClick={() => void save(file.path, file.text, true)}>
                  Save
                </button>{' '}
                <button className="link" onClick={() => void open(file.path, { discard: true })}>
                  Discard
                </button>
              </span>
            )}
            {leaving && !stale && saved !== 'saved' && (
              <span className="meta" data-testid="file-leaving">
                Edits not saved.{' '}
                <button className="link" onClick={() => void save(file.path, file.text).then((done) => done && open(leaving.path, leaving))}>
                  Save
                </button>{' '}
                <button className="link" onClick={() => void open(leaving.path, { ...leaving, discard: true })}>
                  Discard
                </button>
              </span>
            )}
            <span className="meta" data-testid="file-status">
              {file.readOnly
                ? ''
                : saved === 'saved'
                  ? 'Saved'
                  : saved === 'unsaved'
                    ? stale
                      ? 'Unsaved'
                      : prefs.autoSave
                        ? 'Saving soon…'
                        : 'Unsaved (⌘S)'
                    : saved === 'saving'
                      ? 'Saving…'
                      : saved}
            </span>
          </>
        ) : (
          <span className="files-path" />
        )}
        {page && (
          <span className="files-view" role="group" aria-label="View">
            <button aria-pressed={!source} title="Preview" onClick={() => setView((v) => ({ ...v, source: false }))}>
              <EyeIcon size={16} />
              <span>Preview</span>
            </button>
            <button aria-pressed={source} title="View source" onClick={() => setView((v) => ({ ...v, source: true }))}>
              <CodeIcon size={16} />
              <span>Source</span>
            </button>
          </span>
        )}
        <button
          className="icon-button"
          aria-label="Collapse all folders"
          title="Collapse all folders"
          disabled={expanded.size === 0}
          onClick={() => setExpanded(() => new Set<string>())}
        >
          <CollapseAllIcon />
        </button>
        <button
          className="icon-button"
          aria-label="File tree"
          title="Show file tree (⇧⌘Y)"
          aria-pressed={prefs.tree}
          onClick={() => change({ tree: !prefs.tree })}
        >
          <ListIcon />
        </button>
        <MenuButton label="Files settings" entries={menu} right className="icon-button">
          <MoreIcon />
        </MenuButton>
      </div>
      <div className="files-body">
      <div className="files-editor" ref={shownFile}>
        {file ? (
          <>
            {page && !source && (
              <NoteBoundary file={file.path} instead={<p className="problem">Koda can't show this file as a page. Source has its text.</p>}>
                <NoteView threadId={threadId} path={file.path} text={file.text} vault={file.vault} place={visit} onOpen={openLink} onLeave={leftAt} onContents={onContents} />
              </NoteBoundary>
            )}
            {file.readOnly && <OtherFile key={file.path} threadId={threadId} path={file.path} tooLarge={file.readOnly === 'tooLarge'} />}
            {/* Behind the page once it was opened, so that what was typed can still be undone. */}
            {!file.readOnly && (!page || source || edited.current === file.path) && (
              <div className="files-source" hidden={page && !source}>
                <CodeEditor
                  path={file.path}
                  text={file.text}
                  wrap={prefs.wrap}
                  tabSize={prefs.tabSize}
                  onChange={edit}
                  commentBox={comments && !(page && !source) ? threadId : null}
                  onEditor={setEditor}
                />
              </div>
            )}
            {finding !== null && canFind && (
              <FileFind around={shownFile} editor={page && !source ? null : editor} path={file.path} text={file.text} asked={finding} onClose={() => setFinding(null)} />
            )}
          </>
        ) : (
          <div className="files-empty">
            <span className="empty-icon">
              <FolderIcon size={31} />
            </span>
            <p>Open files appear here</p>
            <p className="meta">Pick a file in the tree, or click a file path in the conversation.</p>
          </div>
        )}
        {error && <p className="problem">{error}</p>}
      </div>
      {prefs.tree && (
        <nav className="files-tree" aria-label="Files">
          <label className="files-filter-box">
            <SearchIcon />
            <input
              ref={filterBox}
              className="files-filter"
              aria-label="Filter files"
              placeholder="Filter, or ? to search"
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Escape') setFilter('');
              }}
            />
          </label>
          {found
            ? found.map((f) => (
                <button key={f.relative} className="tree-row" title={f.relative} onClick={() => void open(f.relative)}>
                  <span className="chevron" aria-hidden>
                    <FileIcon size={18} />
                  </span>
                  <span className="tree-name">{f.relative}</span>
                </button>
              ))
            : rows('', 0)}
        </nav>
      )}
      </div>
    </div>
  );
}
