// The Terminal pane, as Claude Code's desktop app has one beside the
// thread (as of 2026-11-29): a shell in the thread's
// folder, drawn by xterm.js, with a "⋯" menu of Find in terminal (Cmd+F),
// Cursor style, Blink cursor, Copy on select and Scrollback.
//
// Drawn with xterm's WebGL renderer, as VS Code's terminal is: its DOM
// renderer styles text with `<style>` elements made at run time, which the
// page's content policy (styles from the app's own files only) refuses.
// Without WebGL it falls back to the DOM renderer, whose font and colours
// then come from the app's stylesheet (`.terminal-host`).
//
// Koda's shell runs in its sandbox for the thread's folder unless the
// user opens one outside it, which a system dialog confirms each time; the
// first line says which. The server runs it (`command/exec`, as Codex's);
// its output comes with the other messages.
import '@xterm/xterm/css/xterm.css';
import { FitAddon } from '@xterm/addon-fit';
import { SearchAddon } from '@xterm/addon-search';
import { WebglAddon } from '@xterm/addon-webgl';
import { Terminal } from '@xterm/xterm';
import { type ReactNode, useEffect, useRef, useState } from 'react';
import type { RpcMessage } from './bridge';
import { CloseIcon, MoreIcon } from './Icons';
import { type Entry, MenuButton } from './Menu';
import { useReconnects } from './reconnects';
import { useSandbox } from './sandboxed';
import { onPaneEnd } from './sidePanels';

export type CursorStyle = 'block' | 'bar' | 'underline';

export interface TerminalPrefs {
  cursor: CursorStyle;
  blink: boolean;
  copyOnSelect: boolean;
  scrollback: number;
}

const PREFS_KEY = 'koda.terminal';
/** Claude's defaults, from its menu: Block, blinking, 10,000 lines. */
export const DEFAULT_TERMINAL: TerminalPrefs = { cursor: 'block', blink: true, copyOnSelect: false, scrollback: 10_000 };

export function loadTerminalPrefs(storage: Pick<Storage, 'getItem'>): TerminalPrefs {
  try {
    const s = JSON.parse(storage.getItem(PREFS_KEY) ?? '{}') as Partial<TerminalPrefs>;
    return {
      cursor: s.cursor === 'bar' || s.cursor === 'underline' ? s.cursor : 'block',
      blink: s.blink !== false,
      copyOnSelect: s.copyOnSelect === true,
      scrollback: [1_000, 10_000, 100_000].includes(s.scrollback ?? 0) ? s.scrollback! : 10_000,
    };
  } catch {
    return DEFAULT_TERMINAL;
  }
}

/** What Restart opens: a shell in the sandbox, where Koda has one. */
export const restartDescription = (sandbox: boolean) => (sandbox ? "A new shell in Koda's sandbox" : 'A new shell');

/** The bytes in a `command/exec/outputDelta` for `processId`, if it is one. */
export function outputFor(message: RpcMessage, processId: string): Uint8Array | null {
  if (message.method !== 'command/exec/outputDelta') return null;
  const p = message.params as { processId?: string; deltaBase64?: string } | undefined;
  if (p?.processId !== processId || !p.deltaBase64) return null;
  return Uint8Array.from(atob(p.deltaBase64), (c) => c.charCodeAt(0));
}

/**
 * A shell the pane started, kept while the pane isn't drawn. Popping the
 * pane out to a window of its own, docking it back, or showing its thread
 * again after another thread was shown draws the pane again, and the new
 * drawing takes the shell over, with what it printed so far. It closes only
 * when its tab does, its thread is archived or deleted (`sidePanels.ts`),
 * or the page goes.
 */
interface Shell {
  processId: string | null;
  /** The first line the pane writes: which shell, and where. */
  intro: string;
  /** What it printed, the last [`BACKLOG_BYTES`] of it, for a pane that takes it over. */
  backlog: Uint8Array[];
  size: number;
  /** The line written when it ended, once it has. */
  ended: string | null;
  /** The drawing it prints to now, if any. */
  sink: ((bytes: Uint8Array | string) => void) | null;
  /** The window's document it was last drawn in. */
  drawnIn: Document | null;
  /** Stop hearing its output and its end. */
  stop(): void;
}

/** The shells by thread: one Terminal pane each. */
const shells = new Map<string, Shell>();
const BACKLOG_BYTES = 512 * 1024;

function keep(shell: Shell, bytes: Uint8Array) {
  shell.backlog.push(bytes);
  shell.size += bytes.length;
  while (shell.size > BACKLOG_BYTES && shell.backlog.length > 1) shell.size -= shell.backlog.shift()!.length;
  shell.sink?.(bytes);
}

function close(threadId: string, shell: Shell) {
  shell.stop();
  if (shells.get(threadId) === shell) shells.delete(threadId);
  if (shell.processId && !shell.ended) void window.koda.terminalClose({ processId: shell.processId }).catch(() => {});
}

onPaneEnd('terminal', {
  // The Terminal's tab closed: its shell does.
  closed: (threadId) => {
    const shell = shells.get(threadId);
    if (shell) close(threadId, shell);
  },
  // The thread went: the main process closes its shells as it hears so;
  // what is kept here goes.
  forgotten: (threadId) => {
    shells.get(threadId)?.stop();
    shells.delete(threadId);
  },
});

/** Start a shell for `threadId`, its output kept as it comes. */
function startShell(threadId: string, unsandboxed: boolean, size: { rows: number; cols: number }): Shell {
  // Output that comes before the page knows the shell's id waits for it.
  const early: RpcMessage[] = [];
  const shell: Shell = { processId: null, intro: '', backlog: [], size: 0, ended: null, sink: null, drawnIn: null, stop: () => {} };
  const say = (line: string) => {
    shell.intro += line;
    shell.sink?.(line);
  };
  const stopMessages = window.koda.onMessages((batch: RpcMessage[]) => {
    for (const m of batch) {
      if (!shell.processId) {
        if (m.method === 'command/exec/outputDelta') early.push(m);
        continue;
      }
      const bytes = outputFor(m, shell.processId);
      if (bytes) keep(shell, bytes);
    }
  });
  const stopExit = window.koda.onTerminalExited((exit) => {
    if (exit.processId !== shell.processId) return;
    shell.ended = `\r\n\x1b[2m[The shell ended${exit.exitCode === null ? '' : ` (${exit.exitCode})`}. ⋯ › Restart starts another.]\x1b[0m\r\n`;
    shell.sink?.(shell.ended);
  });
  shell.stop = () => {
    stopMessages();
    stopExit();
  };
  shells.set(threadId, shell);
  void window.koda.terminalStart({ threadId, unsandboxed, size }).then(
    (opened) => {
      if (!opened) {
        say('\x1b[2mNot opened. ⋯ › Restart starts another.\x1b[0m\r\n');
        return;
      }
      shell.processId = opened.processId;
      say(
        opened.sandboxed
          ? `\x1b[2mIn Koda's sandbox: writes only in ${opened.folder} and temporary folders; no network.\x1b[0m\r\n`
          : `\x1b[33mOutside Koda's sandbox: this shell runs as you.\x1b[0m\r\n`,
      );
      for (const m of early.splice(0)) {
        const bytes = outputFor(m, opened.processId);
        if (bytes) keep(shell, bytes);
      }
      // A tab that closed meanwhile, or a thread that went, closes the shell it asked for.
      if (shells.get(threadId) !== shell) close(threadId, shell);
    },
    (e: Error) => say(`\x1b[31m${e.message.replace(/^(Error invoking remote method '[^']+': )?(Error: )?/, '')}\x1b[0m\r\n`),
  );
  return shell;
}

/** The theme from the app's own colours. */
function theme() {
  const css = getComputedStyle(document.documentElement);
  const v = (name: string) => css.getPropertyValue(name).trim();
  return { background: v('--bg'), foreground: v('--text'), cursor: v('--text'), selectionBackground: v('--hover') };
}

interface Props {
  threadId: string;
  /** Buttons at the tab row's right: this pane's "⋯". */
  onActions(actions: ReactNode): void;
}

export function TerminalPane({ threadId, onActions }: Props) {
  const host = useRef<HTMLDivElement>(null);
  const term = useRef<Terminal | null>(null);
  const search = useRef<SearchAddon | null>(null);

  const [prefs, setPrefs] = useState<TerminalPrefs>(() => loadTerminalPrefs(localStorage));
  const [finding, setFinding] = useState<string | null>(null);
  // Starting again: a new shell, sandboxed unless asked.
  const [run, setRun] = useState<{ n: number; unsandboxed: boolean }>({ n: 0, unsandboxed: false });
  // Restart asks for a new shell; drawn again (popped out or docked), the pane takes its shell over.
  const restarting = useRef(false);
  const restart = (unsandboxed: boolean) => {
    restarting.current = true;
    setRun((r) => ({ n: r.n + 1, unsandboxed }));
  };

  const change = (next: Partial<TerminalPrefs>) =>
    setPrefs((now) => {
      const merged = { ...now, ...next };
      try {
        localStorage.setItem(PREFS_KEY, JSON.stringify(merged));
      } catch {
        // held until the app closes
      }
      return merged;
    });

  useEffect(() => {
    const t = term.current;
    if (!t) return;
    t.options.cursorStyle = prefs.cursor;
    t.options.cursorBlink = prefs.blink;
    t.options.scrollback = prefs.scrollback;
  }, [prefs]);

  // The server stops a connection's shells with it: once the app has
  // reconnected, a shell that was running has ended.
  const lostShell = useRef<(() => void) | null>(null);
  const reconnects = useReconnects();
  const sandbox = useSandbox();
  useEffect(() => {
    if (reconnects > 0) lostShell.current?.();
  }, [reconnects]);

  // One shell per run: xterm on the page, the shell on the server.
  useEffect(() => {
    const el = host.current;
    if (!el) return;
    const t = new Terminal({
      cursorStyle: prefs.cursor,
      cursorBlink: prefs.blink,
      scrollback: prefs.scrollback,
      // A monospace stack of its own: xterm measures one cell to lay out every row.
      fontFamily: 'ui-monospace, "SF Mono", Menlo, Monaco, Consolas, monospace',
      fontSize: 12,
      theme: theme(),
      allowProposedApi: false,
      // Its text as an accessibility tree too, for VoiceOver: the WebGL
      // renderer draws on a canvas, which a screen reader can't read.
      screenReaderMode: true,
      // Text a program coloured for a dark background stays readable on a
      // light one, as VS Code's terminal keeps it.
      minimumContrastRatio: 4.5,
    });
    const fit = new FitAddon();
    const find = new SearchAddon();
    t.loadAddon(fit);
    t.loadAddon(find);
    t.open(el);
    try {
      const webgl = new WebglAddon();
      webgl.onContextLoss(() => webgl.dispose());
      t.loadAddon(webgl);
    } catch {
      // No WebGL here: the DOM renderer, styled by the stylesheet.
    }
    fit.fit();
    term.current = t;
    search.current = find;
    // The thread's shell: the one this pane had, drawn again, or a new one.
    let shell = shells.get(threadId);
    if (shell && restarting.current) {
      close(threadId, shell);
      shell = undefined;
    }
    restarting.current = false;
    // Taken over in another window (popped out, docked), the pane has the
    // keyboard, as one just moved there; drawn again where it was (its
    // thread shown again), it leaves the keyboard where it is.
    const moved = Boolean(shell) && shell!.drawnIn !== el.ownerDocument;
    const adopted = Boolean(shell);
    if (shell) {
      t.write(shell.intro);
      for (const bytes of shell.backlog) t.write(bytes);
      if (shell.ended) t.write(shell.ended);
    } else {
      shell = startShell(threadId, run.unsandboxed, { rows: t.rows, cols: t.cols });
    }
    const mine = shell;
    const write = (bytes: Uint8Array | string) => t.write(bytes);
    let focusing: typeof write | null = null;
    mine.sink = write;
    mine.drawnIn = el.ownerDocument;
    lostShell.current = () => {
      if (!mine.processId || mine.ended) return;
      mine.ended = "\r\n\x1b[2m[The shell ended with the connection to Koda's server. ⋯ › Restart starts another.]\x1b[0m\r\n";
      t.write(mine.ended);
    };
    const typed = t.onData((data) => {
      if (mine.processId && !mine.ended) void window.koda.terminalWrite({ processId: mine.processId, data }).catch(() => {});
    });
    const selected = t.onSelectionChange(() => {
      if (copyOnSelect.current && t.hasSelection()) void navigator.clipboard.writeText(t.getSelection()).catch(() => {});
    });
    // The observer of the window the pane is in: a popped-out pane's own.
    const Observer = el.ownerDocument.defaultView?.ResizeObserver ?? ResizeObserver;
    const observer = new Observer(() => {
      fit.fit();
      if (mine.processId && !mine.ended) void window.koda.terminalResize({ processId: mine.processId, size: { rows: t.rows, cols: t.cols } }).catch(() => {});
    });
    observer.observe(el);
    if (moved) t.focus();
    else if (!adopted) {
      // Focus once the shell has said where it runs.
      focusing = (bytes) => {
        write(bytes);
        if (mine.processId) {
          mine.sink = write;
          t.focus();
        }
      };
      mine.sink = focusing;
    }
    return () => {
      lostShell.current = null;
      observer.disconnect();
      typed.dispose();
      selected.dispose();
      // The shell runs on: the pane drawn next (popped out, docked, or its
      // thread shown again) takes it over. Closing its tab closes it.
      if (mine.sink === write || mine.sink === focusing) mine.sink = null;
      t.dispose();
      term.current = null;
    };
    // Prefs apply above without a new shell.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [threadId, run]);

  const copyOnSelect = useRef(prefs.copyOnSelect);
  copyOnSelect.current = prefs.copyOnSelect;

  // Cmd+F with the terminal in focus finds in it.
  useEffect(() => {
    const el = host.current;
    if (!el) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && !e.shiftKey && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        e.stopPropagation();
        setFinding((f) => f ?? '');
      }
    };
    el.addEventListener('keydown', onKey, true);
    return () => el.removeEventListener('keydown', onKey, true);
  }, []);

  const menu: Entry[] = [
    { type: 'item', id: 'find', label: 'Find in terminal', hint: '⌘F', onPick: () => setFinding((f) => f ?? '') },
    { type: 'separator' },
    {
      type: 'submenu',
      id: 'cursor',
      label: 'Cursor style',
      detail: prefs.cursor[0].toUpperCase() + prefs.cursor.slice(1),
      entries: (['block', 'bar', 'underline'] as CursorStyle[]).map(
        (c): Entry => ({ type: 'item', id: c, label: c[0].toUpperCase() + c.slice(1), checked: prefs.cursor === c, onPick: () => change({ cursor: c }) }),
      ),
    },
    { type: 'item', id: 'blink', label: 'Blink cursor', checked: prefs.blink, toggle: true, onPick: () => change({ blink: !prefs.blink }) },
    {
      type: 'item',
      id: 'copy',
      label: 'Copy on select',
      checked: prefs.copyOnSelect,
      toggle: true,
      onPick: () => change({ copyOnSelect: !prefs.copyOnSelect }),
    },
    {
      type: 'submenu',
      id: 'scrollback',
      label: 'Scrollback',
      detail: `${prefs.scrollback.toLocaleString('en-US')} lines`,
      entries: [1_000, 10_000, 100_000].map(
        (n): Entry => ({
          type: 'item',
          id: String(n),
          label: `${n.toLocaleString('en-US')} lines`,
          checked: prefs.scrollback === n,
          onPick: () => change({ scrollback: n }),
        }),
      ),
    },
    { type: 'separator' },
    { type: 'item', id: 'restart', label: 'Restart', description: restartDescription(sandbox), onPick: () => restart(false) },
    {
      type: 'item',
      id: 'outside',
      label: 'Open outside the sandbox…',
      description: 'A new shell that runs as you, after you confirm',
      onPick: () => restart(true),
    },
  ];

  // The "⋯" at the tab row's right, as Claude's terminal has it.
  useEffect(() => {
    onActions(
      <MenuButton label="Terminal settings" entries={menu} right className="icon-button">
        <MoreIcon />
      </MenuButton>,
    );
    return () => onActions(null);
    // `menu` is rebuilt each render from `prefs` and `sandbox`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [prefs, sandbox]);

  return (
    <div className="terminal-pane" data-testid="terminal-pane">
      {finding !== null && (
        <div className="review-search">
          <input
            autoFocus
            aria-label="Find in terminal"
            placeholder="Find in terminal"
            value={finding}
            onChange={(e) => {
              setFinding(e.target.value);
              search.current?.findNext(e.target.value, { incremental: true });
            }}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                if (e.shiftKey) search.current?.findPrevious(finding);
                else search.current?.findNext(finding);
              }
              if (e.key === 'Escape') {
                setFinding(null);
                search.current?.clearDecorations();
                term.current?.focus();
              }
            }}
          />
          <button className="icon-button" aria-label="Close find" onClick={() => setFinding(null)}>
            <CloseIcon />
          </button>
        </div>
      )}
      <div className="terminal-host" ref={host} data-testid="terminal" />
    </div>
  );
}
