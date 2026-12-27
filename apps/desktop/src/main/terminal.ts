// The Terminal pane's shells, as Claude Code's desktop app has a terminal
// beside the thread: run by Koda's server with Codex's `command/exec`, in
// a terminal (`tty`), their output arriving as `command/exec/outputDelta`
// with the other messages. The main process starts and types into them;
// the page names only a thread and a terminal this window opened.
//
// The main process's connection owns them, as Codex ties a `command/exec`
// process to the connection that started it rather than to a thread. Each
// is its thread's, as Claude Code's terminal is: it runs on while another
// thread is on screen and closes when the page closes it (its tab), when
// its thread is archived or deleted, or with the page.
//
// A shell runs in Koda's sandbox for the thread's folder (writes there and
// in the temporary folders; no network), as Codex's `command/exec` runs in
// the user's sandbox. One outside the sandbox, as the user, needs the user
// to confirm it in a system dialog each time.
import { folderFor, type FolderDeps } from './folders';

export interface TerminalDeps extends FolderDeps {
  /** Whether the user confirmed a terminal outside the sandbox, in `folder`; `none` where Koda has no sandbox. */
  confirmUnsandboxed(folder: string, none: boolean): Promise<boolean>;
  /** The user's login shell. */
  shell: string;
  /** Tell the page a terminal ended. */
  exited(processId: string, exitCode: number | null): void;
}

export interface OpenedTerminal {
  processId: string;
  folder: string;
  sandboxed: boolean;
}

interface Size {
  rows: number;
  cols: number;
}

function size(sent: unknown): Size {
  const s = sent as Partial<Size> | null;
  const ok = (n: unknown) => typeof n === 'number' && Number.isInteger(n) && n > 0 && n < 1000;
  return s && ok(s.rows) && ok(s.cols) ? { rows: s.rows!, cols: s.cols! } : { rows: 24, cols: 80 };
}

/** The terminals this window opened, and the thread each is for. */
export class Terminals {
  private readonly open = new Map<string, string>();
  private next = 1;

  /** A shell in the thread `sent.threadId` names, sandboxed unless `sent.unsandboxed` and the user confirms. */
  async start(deps: TerminalDeps, sent: unknown): Promise<OpenedTerminal | null> {
    const s = sent as { threadId?: unknown; unsandboxed?: unknown; size?: unknown } | null;
    const folder = await folderFor(deps, { threadId: s?.threadId, folder: 'project' });
    // Where Koda has no sandbox a shell runs outside one, whatever was asked.
    const state = await deps.request('state/read', {}).catch(() => null);
    const none = (state as { sandbox?: { available?: boolean } } | null)?.sandbox?.available === false;
    const unsandboxed = none || s?.unsandboxed === true;
    if (unsandboxed && !(await deps.confirmUnsandboxed(folder, none))) return null;
    const processId = `terminal-${this.next++}`;
    this.open.set(processId, String(s?.threadId));
    void deps
      .request('command/exec', {
        command: [deps.shell, '-l'],
        processId,
        tty: true,
        disableTimeout: true,
        disableOutputCap: true,
        size: size(s?.size),
        cwd: folder,
        env: { TERM: 'xterm-256color', COLORTERM: 'truecolor' },
        ...(unsandboxed ? { sandboxPolicy: { type: 'dangerFullAccess' } } : {}),
      })
      .then(
        (answer) => (answer as { exitCode?: number }).exitCode ?? null,
        () => null,
      )
      .then((code) => {
        this.open.delete(processId);
        deps.exited(processId, code);
      });
    return { processId, folder, sandboxed: !unsandboxed };
  }

  private mine(sent: unknown): string {
    const id = (sent as { processId?: unknown } | null)?.processId;
    if (typeof id !== 'string' || !this.open.has(id)) throw new Error('refused: not a terminal this window opened');
    return id;
  }

  /** Typing, as the terminal on the page sends it. */
  async write(deps: TerminalDeps, sent: unknown): Promise<void> {
    const processId = this.mine(sent);
    const data = (sent as { data?: unknown }).data;
    if (typeof data !== 'string') throw new Error('refused: typing is text');
    await deps.request('command/exec/write', { processId, deltaBase64: Buffer.from(data, 'utf8').toString('base64') });
  }

  async resize(deps: TerminalDeps, sent: unknown): Promise<void> {
    const processId = this.mine(sent);
    await deps.request('command/exec/resize', { processId, size: size((sent as { size?: unknown }).size) });
  }

  /** Close every terminal: the page that opened them is gone (`page-reset.ts`). */
  async closeAll(deps: TerminalDeps): Promise<void> {
    const ids = [...this.open.keys()];
    this.open.clear();
    await Promise.allSettled(ids.map((processId) => deps.request('command/exec/terminate', { processId })));
  }

  /** Close thread `threadId`'s terminals: it was archived or deleted. */
  async closeThread(deps: TerminalDeps, threadId: string): Promise<void> {
    const ids = [...this.open].filter(([, thread]) => thread === threadId).map(([processId]) => processId);
    for (const processId of ids) this.open.delete(processId);
    await Promise.allSettled(ids.map((processId) => deps.request('command/exec/terminate', { processId })));
  }

  /** Close it: the shell and what it started stop. */
  async close(deps: TerminalDeps, sent: unknown): Promise<void> {
    const processId = this.mine(sent);
    this.open.delete(processId);
    await deps.request('command/exec/terminate', { processId }).catch(() => {});
  }
}
