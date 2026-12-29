// Koda's desktop app, main process: it starts or joins Koda's background
// server (`connection.ts`), owns the connection to it, and passes the page
// only what `relay.ts` allows. The page runs sandboxed, without Node, served
// from app://koda/ under a strict content policy, and can't load anything
// else.
import {
  app,
  BrowserWindow,
  dialog,
  ipcMain,
  Menu,
  nativeImage,
  Notification,
  powerSaveBlocker,
  protocol,
  screen,
  session,
  shell,
  systemPreferences,
  type IpcMainEvent,
  type IpcMainInvokeEvent,
} from 'electron';
import { execFile } from 'node:child_process';
import { existsSync, statSync } from 'node:fs';
import { mkdir, readFile, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { loadState, minimumSize, openingState, saveState } from './window-state';
import { answerRefusal } from './answers';
import {
  type AttachmentDeps,
  droppedFiles,
  MAX_PASTE_BYTES,
  pastedImage,
  pickFiles,
  searchFiles,
  THUMBNAIL_SIZE,
  thumbnail,
  Vouched,
  vouchImagesIn,
} from './attachments';
import { appPrefs, DEFAULT_APP_PREFS, KeepAwake } from './app-prefs';
import { HELP_URL, menuTemplate } from './app-menu';
import { releaseWithPage } from './page-reset';
import { Connection } from './connection';
import { type FolderDeps, openTerminalIn, revealFolder, workingTreeDiff } from './folders';
import type { RpcId } from './koda-client';
import { refusal } from './relay';
import { clearNotesVault, type NotesVaultDeps, pickNotesVault, readNotesVault } from './notes-vault';
import { readPromptSuggestions, setPromptSuggestions } from './prompt-suggestions';
import { saveDefaultEffort, saveDefaultModel } from './default-model';
import { readInstructions, writeInstructions } from './instructions';
import { appendHistory, historyFile, readHistory } from './history';
import { readAutoCompactLimit, setAutoCompactLimit } from './auto-compact';
import { readAutoReview, setAutoReview } from './auto-review';
import { readAllowedCommands, removeAllowedCommand } from './allowed-commands';
import { readNetworkHosts, removeNetworkHost } from './network-hosts';
import {
  addPrivateFolder,
  addProjectFolder,
  type PrivateFolderDeps,
  readPrivateFolders,
  readProjectFolders,
  setPrivateFolder,
  setProjectFolder,
} from './private-folders';
import {
  archiveThread,
  deleteThread,
  folderIsRepository,
  pickFolder,
  type PickedFolders,
  startThread,
  type ThreadActionDeps,
  setMode,
} from './threads';
import { removeApiKey, setApiKey } from './keys';
import { attention, NO_ATTENTION, notification, OffScreen } from './attention';
import { JobNotices, serverNotice } from './job-notices';
import { deleteJob, type JobActionDeps, saveJob } from './jobs';
import { deleteProject, type ProjectActionDeps, saveProject } from './projects';
import { canStartAtLogin, type LoginStartDeps, startAtLogin } from './login-start';
import { mcpSignIn } from './mcp';
import { startReview } from './review';
import { findKoda, type RunningTurns } from './server';
import { type PullRequestDeps, readPullRequest } from './pull-requests';
import { loginShellPath } from './shell-path';
import { SideChats } from './side-chat';
import { type TerminalDeps, Terminals } from './terminal';
import { fileExists, type FilesDeps, FileWatches, listFolder, noteNames, openOutside, pictureAt, pictureBytes, readFileIn, writeFileIn } from './files';
import { openByKind } from './open-file';
import { BrowserViews } from './browser-views';
import { chooseMacAppPart, type MacAppsDeps, openPrivacy, readMacApps, setMacAppOn, setMacAppsAsk } from './mac-apps';
import { opensOutside } from './outside-links';
import { pageMayUse } from './permissions';
import { Dictation } from './dictation';
import { openOnceQuit, Updates } from './updates';

const APP_VERSION = app.getVersion();
/** Tests run the app unseen, without taking focus. */
const TEST = process.env.KODA_DESKTOP_TEST === '1';
/** How often a newer Koda is looked for while the app runs. */
const UPDATE_CHECK_MS = 60 * 60_000;
const RENDERER_DIR = path.join(__dirname, '../renderer');
const ORIGIN = 'app://koda';
/** Where macOS says which apps may use the microphone. */
const MICROPHONE_SETTINGS = 'x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone';
const CONTENT_POLICY = [
  "default-src 'none'",
  "script-src 'self'",
  "style-src 'self'",
  "img-src 'self' data:",
  "font-src 'self'",
  "connect-src 'none'",
  "base-uri 'none'",
  "form-action 'none'",
  "frame-ancestors 'none'",
].join('; ');
const MIME: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.woff2': 'font/woff2',
};

protocol.registerSchemesAsPrivileged([
  { scheme: 'app', privileges: { standard: true, secure: true, supportFetchAPI: true } },
]);

let win: BrowserWindow | null = null;
/** The app is on its way out: its window closes for good. */
let quitting = false;
let connection: Connection | null = null;

/** What to tell the user about `message` when the window isn't in front, if anything. */
function notice(message: { method?: string; id?: unknown; params?: Record<string, unknown> }): string | null {
  const p = message.params ?? {};
  switch (message.method) {
    case 'item/toolCall/requestApproval':
      // Without the paths, which can say what is private.
      if (p.folderAccess) return 'Koda asks to read something in a private folder.';
      if (p.macApps) return 'Koda asks to read one of your Mac’s apps.';
      return `Koda needs your approval: ${String(p.detail ?? p.tool ?? '')}`.trim();
    case 'item/tool/requestUserInput':
      return `Koda asks: ${String(p.question ?? '')}`;
    case 'turn/loopCap/requestDecision':
      return 'Koda reached its step limit and waits for you.';
    case 'mcpServer/elicitation/request':
      return `${String(p.serverName ?? 'An MCP server')} needs your input.`;
    case 'turn/completed':
      return 'Finished.';
    default:
      return null;
  }
}

/** Only the app's own page, in the app's own window, may use the bridge. */
function fromOurPage(event: IpcMainInvokeEvent | IpcMainEvent): boolean {
  if (!win || event.sender !== win.webContents || !event.senderFrame) return false;
  try {
    // Node gives a custom scheme an opaque origin, so compare scheme and host.
    const url = new URL(event.senderFrame.url);
    return url.protocol === 'app:' && url.host === 'koda';
  } catch {
    return false;
  }
}

function guarded<A extends unknown[], R>(handler: (...args: A) => R) {
  return (event: IpcMainInvokeEvent, ...args: A): R => {
    if (!fromOurPage(event)) throw new Error('refused: not the app page');
    return handler(...args);
  };
}

async function main() {
  await app.whenReady();
  // Claude Code's menus, without Electron's Reload and Force Reload (`app-menu.ts`).
  Menu.setApplicationMenu(
    Menu.buildFromTemplate(menuTemplate(process.platform, !app.isPackaged, () => void shell.openExternal(HELP_URL))),
  );

  // Set once the server's connection is made: what `/picture` reads through.
  let pictures: FilesDeps | null = null;
  // The app's own window alone can ask here: the Browser's pages are in
  // sessions of their own, which don't have this scheme.
  protocol.handle('app', async (request) => {
    const url = new URL(request.url);
    if (url.host === 'koda' && url.pathname === '/picture') {
      const picture = pictures && (await pictureBytes(pictures, url.searchParams).catch(() => null));
      if (!picture) return new Response('not found', { status: 404 });
      return new Response(new Uint8Array(picture.bytes), {
        headers: { 'Content-Type': picture.type, 'Content-Security-Policy': CONTENT_POLICY, 'X-Content-Type-Options': 'nosniff', 'Cache-Control': 'no-store' },
      });
    }
    const relative = path.normalize(decodeURIComponent(url.pathname === '/' ? '/index.html' : url.pathname));
    const file = path.join(RENDERER_DIR, relative);
    if (url.host !== 'koda' || !file.startsWith(RENDERER_DIR + path.sep)) {
      return new Response('not found', { status: 404 });
    }
    let body: Buffer;
    try {
      body = await readFile(file);
    } catch {
      return new Response('not found', { status: 404 });
    }
    return new Response(new Uint8Array(body), {
      headers: {
        'Content-Type': MIME[path.extname(file)] ?? 'application/octet-stream',
        'Content-Security-Policy': CONTENT_POLICY,
        'X-Content-Type-Options': 'nosniff',
      },
    });
  });
  // Speech to text for the prompt box (`dictation.ts`). Not offered yet: the
  // tests and `KODA_DICTATION` turn it on.
  const dictation = new Dictation({
    request: (method, params) => connection!.request(method, params),
    send: (event) => win?.webContents.send('koda:dictation', event),
    tell: (state) => win?.webContents.send('koda:dictationState', state),
    microphone: async () => {
      // The tests' microphone is Chromium's own fake one: the system is never asked.
      if (TEST || process.platform !== 'darwin') return 'granted';
      return (await systemPreferences.askForMediaAccess('microphone')) ? 'granted' : 'blocked';
    },
  });
  ipcMain.handle('koda:dictationState', guarded(() => dictation.now));
  ipcMain.handle('koda:dictationDownload', guarded(() => dictation.download()));
  ipcMain.handle('koda:dictationCancelDownload', guarded(() => dictation.cancelDownload()));
  ipcMain.handle('koda:dictationStart', guarded((id: unknown, folder: unknown) => dictation.start(id, folder)));
  ipcMain.on('koda:dictationAudio', (event, id: unknown, pcm: unknown) => {
    if (fromOurPage(event)) dictation.audio(id, pcm);
  });
  ipcMain.handle('koda:dictationFinish', guarded((id: unknown) => dictation.finish(id)));
  ipcMain.handle('koda:dictationCancel', guarded((id: unknown) => dictation.cancel(id)));
  ipcMain.handle('koda:microphoneSettings', guarded(() => shell.openExternal(MICROPHONE_SETTINGS)));
  app.on('will-quit', () => dictation.stop());
  // The clipboard write, for the page's Copy buttons, and the microphone where dictation is offered; nothing else.
  session.defaultSession.setPermissionRequestHandler((_contents, permission, callback, details) =>
    callback(pageMayUse(permission, details.requestingUrl, ORIGIN, details, dictation.offered)),
  );
  session.defaultSession.setPermissionCheckHandler((_contents, permission, requestingOrigin, details) =>
    pageMayUse(permission, requestingOrigin, ORIGIN, details, dictation.offered),
  );
  // Nothing from outside the app: every other request is cancelled.
  session.defaultSession.webRequest.onBeforeRequest((details, callback) => {
    const ours = details.url.startsWith(ORIGIN + '/') || details.url.startsWith('devtools:');
    callback({ cancel: !ours });
  });

  // The server a `koda` started from here gets this environment: the login
  // shell's PATH, since an app opened from the Finder has launchd's.
  const env = { ...process.env, PATH: await loginShellPath(process.env) };
  const bundled = path.join(process.resourcesPath, 'bin', 'koda');
  const conn = new Connection({
    appVersion: APP_VERSION,
    koda: findKoda(process.env, env.PATH, bundled),
    env,
    socket: process.env.KODA_SOCKET || undefined,
  });
  connection = conn;
  // App tests end by stopping the server; closing the connection first keeps
  // the app from reconnecting and starting another, which `koda serve --stop`
  // would then wait on.
  if (TEST) (globalThis as { kodaTestConnection?: Connection }).kodaTestConnection = conn;
  conn.on('status', (status) => win?.webContents.send('koda:status', status));
  if (process.env.KODA_DICTATION) {
    conn.on('status', (status) => {
      // One that makes way for a newer Koda still answers, for a while.
      if (status.state === 'updated') return;
      if (status.state !== 'connected') return dictation.lost();
      dictation.connected().catch((e: unknown) => console.error('dictation:', e));
    });
    conn.on('messages', (batch: Array<{ method?: string; params?: Record<string, unknown> }>) => batch.forEach((message) => dictation.hear(message)));
  }
  // Koda installed past this app (`brew upgrade koda`): the `koda` on the
  // login shell's PATH, never the app's own or KODA_BIN.
  const updates = new Updates({ appVersion: APP_VERSION, find: () => findKoda({}, env.PATH ?? '') });
  if (TEST) (globalThis as { kodaTestUpdates?: Updates }).kodaTestUpdates = updates;
  updates.on('installed', (found) => win?.webContents.send('koda:update', found.version));
  // A server making way for a newer Koda: look now, not at the next focus.
  conn.on('status', (status) => status.state === 'updated' && void updates.check(true));
  ipcMain.handle('koda:update', guarded(() => updates.installed?.version ?? null));
  ipcMain.handle('koda:status', guarded(() => conn.status));
  ipcMain.handle('koda:serverNotes', guarded(() => conn.serverNotes));
  // The files this window may attach to a prompt (`attachments.ts`).
  const vouched = new Vouched();
  conn.on('messages', (batch) => {
    vouchImagesIn(vouched, batch);
    win?.webContents.send('koda:messages', batch);
  });
  ipcMain.handle(
    'koda:request',
    guarded((method: unknown, params: unknown) => {
      const why = refusal(method, params, vouched);
      if (why) throw new Error(`refused: ${why}`);
      return conn.request(method as string, params ?? {}).then((answer) => {
        vouchImagesIn(vouched, answer);
        return answer;
      });
    }),
  );
  ipcMain.handle(
    'koda:respond',
    guarded((id: RpcId, result: unknown) => {
      const why = answerRefusal(conn.openRequest(id), result);
      if (why) throw new Error(`refused: ${why}`);
      conn.respond(id, result);
    }),
  );
  // While the window isn't in front, say when Koda needs you or has finished,
  // as the TUI's notifications do.
  // What Settings says of notifications and of keeping the computer awake.
  let prefs = DEFAULT_APP_PREFS;
  const awake = new KeepAwake(powerSaveBlocker);
  ipcMain.handle(
    'koda:setAppPrefs',
    guarded((sent: unknown) => {
      prefs = appPrefs(sent);
      awake.set(prefs.keepAwake);
    }),
  );
  // As Claude Code's: about a thread of the list you aren't viewing, named
  // by it; clicked, it opens that thread.
  let watched = NO_ATTENTION;
  const offScreen = new OffScreen();
  ipcMain.handle(
    'koda:attention',
    guarded((sent: unknown) => {
      watched = attention(sent);
      offScreen.viewing(watched);
    }),
  );
  /** Show a notification; clicked, it brings the window to the front and opens what it is about. */
  const notify = (shown: { title: string; body: string }, channel?: string, id?: unknown) => {
    if (TEST) (globalThis as { kodaTestNotices?: object[] }).kodaTestNotices = [...((globalThis as { kodaTestNotices?: object[] }).kodaTestNotices ?? []), shown];
    // The tests' window never has the keyboard: each turn they end would notify whoever is at the computer.
    if (TEST || !Notification.isSupported()) return;
    const note = new Notification(shown);
    note.on('click', () => {
      if (!win) return;
      if (win.isMinimized()) win.restore();
      win.show();
      win.focus();
      if (channel) win.webContents.send(channel, id);
    });
    note.show();
  };
  // A scheduled job's run opens its thread; one that never got one, the job's page.
  const jobNotices = new JobNotices();
  const tellOfRun = async ({ run, body }: NonNullable<ReturnType<JobNotices['notice']>>) => {
    const { job } = (await conn.request('job/read', { jobId: run.jobId }).catch(() => ({}))) as { job?: { name: string } };
    // Removed meanwhile.
    if (!job) return;
    if (run.threadId) notify({ title: job.name, body }, 'koda:openThread', run.threadId);
    else notify({ title: job.name, body }, 'koda:openJob', run.jobId);
  };
  conn.on('messages', (batch: Array<{ method?: string; id?: unknown; params?: Record<string, unknown> }>) => {
    const away = batch.map((message) => offScreen.notice(message));
    const runs = batch.map((message) => ({ told: jobNotices.notice(message), its: jobNotices.runsIn(message.params?.threadId) }));
    if (!prefs.notifications || !win) return;
    const focused = win.isFocused();
    for (const [i, message] of batch.entries()) {
      const thread = message.params?.threadId;
      const { told, its } = runs[i];
      if (told && !(focused && watched.viewing.has(told.run.threadId ?? ''))) void tellOfRun(told);
      if (its) continue;
      const viewed = typeof thread === 'string' && watched.viewing.has(thread);
      const shown = notification(watched, thread, viewed ? notice(message) : away[i], focused);
      if (!shown) continue;
      notify(shown, 'koda:openThread', thread);
    }
  });
  // With the window closed its banner about the server is, too, and so would be
  // the jobs' notifications from here on.
  conn.on('status', (status) => {
    if (status.state === 'connected') jobNotices.forget();
    if (!prefs.notifications || !win || win.isVisible()) return;
    const notice = serverNotice(status);
    if (notice) notify(notice);
  });
  // The user's answers about the server, from the window's banners.
  ipcMain.handle(
    'koda:replaceServer',
    guarded((turns: unknown) => {
      if (turns !== 'wait' && turns !== 'stop') throw new Error('refused: wait or stop');
      if (conn.status.state !== 'busy') throw new Error('refused: no older server is waiting');
      void conn.open(turns as RunningTurns);
    }),
  );
  // Threads the main process starts and deletes, with the system's dialogs.
  const threadDeps: ThreadActionDeps = {
    request: (method, params) => conn.request(method, params),
    pickFolder: async () => {
      const picked = win
        ? await dialog.showOpenDialog(win, {
            title: 'Folder for the new thread',
            buttonLabel: 'Use this folder',
            properties: ['openDirectory', 'createDirectory'],
          })
        : { canceled: true, filePaths: [] };
      return picked.canceled ? null : (picked.filePaths[0] ?? null);
    },
    confirmDelete: async (label) => {
      if (!win) return false;
      const answer = await dialog.showMessageBox(win, {
        type: 'warning',
        message: `Delete "${label}"?`,
        detail: 'The conversation is removed from Koda for good. Files it changed stay as they are.',
        buttons: ['Delete', 'Cancel'],
        defaultId: 1,
        cancelId: 1,
      });
      return answer.response === 0;
    },
    isRepository: (folder) =>
      new Promise((resolve) =>
        execFile('git', ['rev-parse', '--is-inside-work-tree'], { cwd: folder, timeout: 10_000 }, (error, stdout) =>
          resolve(!error && stdout.trim() === 'true'),
        ),
      ),
    confirmArchiveAnyway: async (label, worktree, lost) => {
      if (!win) return false;
      // The worktree is detached: a commit there is kept only by a branch,
      // so "commit them" alone wouldn't save anything.
      const answer = await dialog.showMessageBox(win, {
        type: 'warning',
        message: `Archive "${label}" anyway?`,
        detail: `Removing its worktree discards ${lost}: ${worktree}. Cancel to keep them on a branch first (git switch -c <name> in the worktree, then commit).`,
        buttons: ['Archive anyway', 'Cancel'],
        defaultId: 1,
        cancelId: 1,
      });
      return answer.response === 0;
    },
    confirmAuto: async (label) => {
      if (!win) return false;
      const answer = await dialog.showMessageBox(win, {
        type: 'question',
        message: `Let Koda work in Auto in "${label}"?`,
        detail:
          'Koda edits files in the project and runs commands in its sandbox without asking. A command that would leave the sandbox or can lose work goes to a second model, or to you when "Approve for me" is off. Koda still asks before a command reaches a new host.',
        buttons: ['Auto', 'Cancel'],
        defaultId: 0,
        cancelId: 1,
      });
      return answer.response === 0;
    },
  };
  const pickedFolders: PickedFolders = new Set();
  ipcMain.handle('koda:pickFolder', guarded(() => pickFolder(threadDeps, pickedFolders)));
  ipcMain.handle('koda:startThread', guarded((options: unknown) => startThread(threadDeps, pickedFolders, options)));
  ipcMain.handle('koda:isRepository', guarded((folder: unknown) => folderIsRepository(threadDeps, pickedFolders, folder)));
  ipcMain.handle('koda:archiveThread', guarded((id: unknown) => archiveThread(threadDeps, id)));
  ipcMain.handle('koda:deleteThread', guarded((id: unknown) => deleteThread(threadDeps, id)));
  ipcMain.handle('koda:setMode', guarded((id: unknown, mode: unknown) => setMode(threadDeps, id, mode)));
  // Scheduled jobs, made and changed with the same dialogs (`jobs.ts`).
  const jobDeps: JobActionDeps = {
    request: threadDeps.request,
    confirmDeleteJob: async (name) => {
      if (!win) return false;
      const answer = await dialog.showMessageBox(win, {
        type: 'warning',
        message: `Delete the scheduled job "${name}"?`,
        detail: 'It doesn’t run again. The threads of its runs are archived, where you can still read them.',
        buttons: ['Delete', 'Cancel'],
        defaultId: 1,
        cancelId: 1,
      });
      return answer.response === 0;
    },
  };
  ipcMain.handle('koda:saveJob', guarded((sent: unknown) => saveJob(jobDeps, pickedFolders, sent)));
  ipcMain.handle('koda:deleteJob', guarded((id: unknown) => deleteJob(jobDeps, id)));
  // And the projects (`projects.ts`).
  const projectDeps: ProjectActionDeps = {
    request: threadDeps.request,
    confirmDeleteProject: async (name) => {
      if (!win) return false;
      const answer = await dialog.showMessageBox(win, {
        type: 'warning',
        message: `Delete the project "${name}"?`,
        detail: 'Its instructions go with it. Its threads stay, listed by their folders, and so do its files.',
        buttons: ['Delete', 'Cancel'],
        defaultId: 1,
        cancelId: 1,
      });
      return answer.response === 0;
    },
  };
  ipcMain.handle('koda:saveProject', guarded((sent: unknown) => saveProject(projectDeps, pickedFolders, sent)));
  ipcMain.handle('koda:deleteProject', guarded((id: unknown) => deleteProject(projectDeps, id)));
  // Koda's server from login on, offered under the jobs (`login-start.ts`).
  // The tests' never touch this computer's services.
  const loginDeps: LoginStartDeps = { platform: process.platform, env, koda: TEST ? null : findKoda(process.env, env.PATH, bundled) };
  let testLogin = TEST && process.env.KODA_TEST_LOGIN === '1';
  ipcMain.handle('koda:canStartAtLogin', guarded(() => testLogin || canStartAtLogin(loginDeps)));
  ipcMain.handle(
    'koda:startAtLogin',
    // Nothing of the page's goes into it, and `koda serve --uninstall` undoes it.
    guarded(async () => {
      if (!testLogin) await startAtLogin(loginDeps);
      testLogin = false;
    }),
  );
  // The notes vault Settings shows: read and changed here, in config.toml,
  // to a folder the user picks in the system's dialog.
  const vaultDeps: NotesVaultDeps = {
    request: (method, params) => conn.request(method, params),
    pickFolder: async () => {
      const picked = win
        ? await dialog.showOpenDialog(win, {
            title: 'Your notes vault',
            buttonLabel: 'Use this folder',
            properties: ['openDirectory'],
          })
        : { canceled: true, filePaths: [] };
      return picked.canceled ? null : (picked.filePaths[0] ?? null);
    },
  };
  ipcMain.handle('koda:notesVault', guarded(() => readNotesVault(vaultDeps)));
  ipcMain.handle('koda:pickNotesVault', guarded(() => pickNotesVault(vaultDeps)));
  ipcMain.handle('koda:clearNotesVault', guarded(() => clearNotesVault(vaultDeps)));
  // Prompt suggestions, which Settings turns on and off in config.toml.
  ipcMain.handle('koda:promptSuggestions', guarded(() => readPromptSuggestions(vaultDeps)));
  ipcMain.handle('koda:setPromptSuggestions', guarded((sent: unknown) => setPromptSuggestions(vaultDeps, sent)));
  // The model new threads start on, which the model menu saves.
  ipcMain.handle('koda:saveDefaultModel', guarded((sent: unknown) => saveDefaultModel(vaultDeps, sent)));
  ipcMain.handle('koda:saveDefaultEffort', guarded((sent: unknown) => saveDefaultEffort(vaultDeps, sent)));
  // What was typed, shared with the TUI's history file, for ↑/↓ and Ctrl+R.
  ipcMain.handle('koda:history', guarded(() => readHistory(historyFile())));
  ipcMain.handle('koda:appendHistory', guarded((sent: unknown) => appendHistory(historyFile(), sent)));
  // Where threads compact, which the Context card's menu sets in config.toml.
  ipcMain.handle('koda:autoCompactLimit', guarded(() => readAutoCompactLimit(vaultDeps)));
  ipcMain.handle('koda:setAutoCompactLimit', guarded((sent: unknown) => setAutoCompactLimit(vaultDeps, sent)));
  // The hosts allowed or refused for good, which Settings lists and removes.
  ipcMain.handle('koda:networkHosts', guarded(() => readNetworkHosts(vaultDeps)));
  ipcMain.handle('koda:removeNetworkHost', guarded((sent: unknown) => removeNetworkHost(vaultDeps, sent)));
  // The folders closed to threads, which Settings and a project's page change.
  const privateDeps: PrivateFolderDeps = {
    request: (method, params) => conn.request(method, params),
    home: app.getPath('home'),
    pick: async () => {
      const picked = win
        ? await dialog.showOpenDialog(win, {
            title: 'A private folder or file',
            buttonLabel: 'Keep private',
            properties: ['openDirectory', 'openFile', 'showHiddenFiles'],
          })
        : { canceled: true, filePaths: [] };
      return picked.canceled ? null : (picked.filePaths[0] ?? null);
    },
    confirmOpen: async (folder) => {
      if (!win) return false;
      const { response } = await dialog.showMessageBox(win, {
        type: 'question',
        message: `Stop keeping “${folder}” private?`,
        detail: 'Every thread can then read it.',
        buttons: ['Open to every thread', 'Cancel'],
        defaultId: 1,
        cancelId: 1,
      });
      return response === 0;
    },
    isFile: (file) => statSync(file, { throwIfNoEntry: false })?.isFile() ?? false,
    inRepository: (folder) => existsSync(path.join(folder, '.git')),
  };
  ipcMain.handle('koda:privateFolders', guarded(() => readPrivateFolders(privateDeps)));
  ipcMain.handle('koda:addPrivateFolder', guarded(() => addPrivateFolder(privateDeps)));
  ipcMain.handle('koda:setPrivateFolder', guarded((sent: unknown) => setPrivateFolder(privateDeps, sent)));
  const macAppsDeps: MacAppsDeps = { request: (method, params) => conn.request(method, params) };
  ipcMain.handle('koda:macApps', guarded(() => readMacApps(macAppsDeps)));
  ipcMain.handle('koda:setMacAppOn', guarded((sent: unknown) => setMacAppOn(macAppsDeps, sent)));
  ipcMain.handle('koda:chooseMacAppPart', guarded((sent: unknown) => chooseMacAppPart(macAppsDeps, sent)));
  ipcMain.handle('koda:setMacAppsAsk', guarded((ask: unknown) => setMacAppsAsk(macAppsDeps, ask)));
  ipcMain.handle('koda:openMacAppPrivacy', guarded((app: unknown) => openPrivacy(macAppsDeps, app, { show: (path) => shell.showItemInFolder(path), open: (url) => shell.openExternal(url) })));
  ipcMain.handle('koda:projectFolders', guarded((id: unknown) => readProjectFolders(privateDeps, id)));
  ipcMain.handle('koda:addProjectFolder', guarded((id: unknown) => addProjectFolder(privateDeps, id)));
  ipcMain.handle('koda:setProjectFolder', guarded((sent: unknown) => setProjectFolder(privateDeps, sent)));
  const confirmAutoReview = async () => {
    if (!win) return false;
    const answer = await dialog.showMessageBox(win, {
      type: 'question',
      message: 'Let a second model approve commands for you?',
      detail:
        'In Auto, it checks each command that would leave the sandbox or can lose work, and runs it if it does what you asked for. What it allows runs with your full access. Each check costs about a cent.',
      buttons: ['Approve for me', 'Cancel'],
      defaultId: 0,
      cancelId: 1,
    });
    return answer.response === 0;
  };
  ipcMain.handle('koda:autoReview', guarded(() => readAutoReview(vaultDeps)));
  ipcMain.handle('koda:setAutoReview', guarded((sent: unknown) => setAutoReview({ ...vaultDeps, confirmOn: confirmAutoReview }, sent)));
  ipcMain.handle('koda:allowedCommands', guarded(() => readAllowedCommands(vaultDeps)));
  ipcMain.handle('koda:removeAllowedCommand', guarded((sent: unknown) => removeAllowedCommand(vaultDeps, sent)));
  // The Environment card's folder menus: Show in Finder, Open in terminal.
  const folderDeps: FilesDeps = {
    // Elsewhere files don't name their app.
    openFile: async (file) => (process.platform === 'darwin' ? openByKind(file) : !(await shell.openPath(file))),
    showFile: (file) => shell.showItemInFolder(file),
    request: (method, params) => conn.request(method, params),
    isFolder: (folder) => stat(folder).then((found) => found.isDirectory(), () => false),
    reveal: (folder) => void shell.openPath(folder),
    openTerminal: (folder) =>
      new Promise((resolve, reject) => {
        if (process.platform !== 'darwin') {
          reject(new Error('refused: Open in terminal is on a Mac only'));
          return;
        }
        // `folderFor` checked it is absolute, so it can't read as an option.
        execFile('open', ['-a', 'Terminal', folder], (error) => (error ? reject(error) : resolve()));
      }),
  };
  pictures = folderDeps;
  ipcMain.handle('koda:revealFolder', guarded((sent: unknown) => revealFolder(folderDeps, sent)));
  const mcpDeps = { request: (method: string, params: unknown) => conn.request(method, params), openExternal: (url: string) => shell.openExternal(url) };
  ipcMain.handle('koda:mcpSignIn', guarded((name: unknown) => mcpSignIn(mcpDeps, name)));
  // Settings' API keys (`main/keys.ts`): removing one waits for a yes here.
  const keyDeps = {
    request: (method: string, params: unknown) => conn.request(method, params),
    confirmRemove: async (name: string, envKey: string) => {
      if (!win) return false;
      const answer = await dialog.showMessageBox(win, {
        type: 'warning',
        message: `Remove the stored key for ${name}?`,
        detail: `Koda forgets it; to use ${name} again you enter the key again. A key set in ${envKey} in your shell still counts.`,
        buttons: ['Remove', 'Cancel'],
        defaultId: 1,
        cancelId: 1,
      });
      return answer.response === 0;
    },
  };
  ipcMain.handle('koda:setApiKey', guarded((target: unknown, key: unknown) => setApiKey(keyDeps, target, key)));
  ipcMain.handle('koda:removeApiKey', guarded((target: unknown) => removeApiKey(keyDeps, target)));
  // `/review [target]`: the target read with git in the thread's folder (`main/review.ts`).
  const reviewDeps = {
    ...folderDeps,
    git: (cwd: string, args: string[]) =>
      new Promise<string | null>((resolve) =>
        execFile('git', args, { cwd, timeout: 10_000 }, (error, stdout) => resolve(error ? null : stdout.trim() || null)),
      ),
  };
  ipcMain.handle('koda:startReview', guarded((threadId: unknown, arg: unknown) => startReview(reviewDeps, threadId, arg)));
  ipcMain.handle('koda:workingTreeDiff', guarded((sent: unknown) => workingTreeDiff(folderDeps, sent)));
  // The pull requests a thread opened: `gh` from the login shell's PATH, never asking anything itself.
  const pullRequestDeps: PullRequestDeps = {
    gh: (args) =>
      new Promise((resolve) =>
        execFile(
          'gh',
          args,
          { env: { ...env, GH_PROMPT_DISABLED: '1', GH_NO_UPDATE_NOTIFIER: '1' }, timeout: 20_000 },
          (error, stdout, stderr) => resolve({ stdout, stderr, code: error ? (error.code ?? null) : 0 }),
        ),
      ),
  };
  ipcMain.handle('koda:pullRequest', guarded((url: unknown) => readPullRequest(pullRequestDeps, url)));
  // Files attached to a prompt: picked, dropped, pasted or found by `@`.
  const pasteFolder = path.join(tmpdir(), 'koda-app-pasted');
  const attachmentDeps: AttachmentDeps = {
    request: (method, params) => conn.request(method, params),
    pickFiles: async () => {
      const picked = win
        ? await dialog.showOpenDialog(win, {
            title: 'Add files or photos',
            buttonLabel: 'Add',
            properties: ['openFile', 'multiSelections'],
          })
        : { canceled: true, filePaths: [] };
      return picked.canceled ? [] : picked.filePaths;
    },
    kindOf: async (p) => {
      const found = await stat(p).catch(() => null);
      return found?.isDirectory() ? 'folder' : found?.isFile() ? 'file' : null;
    },
    writeFile: async (p, bytes) => {
      await mkdir(path.dirname(p), { recursive: true, mode: 0o700 });
      await writeFile(p, bytes, { mode: 0o600, flag: 'wx' });
    },
    pasteFolder,
    thumbnail: async (p) => {
      const found = await stat(p).catch(() => null);
      if (!found?.isFile() || found.size > MAX_PASTE_BYTES) return null;
      const image = nativeImage.createFromPath(p);
      if (image.isEmpty()) return null;
      const { width, height } = image.getSize();
      const scale = Math.min(1, THUMBNAIL_SIZE / Math.max(width, height));
      const small =
        scale < 1
          ? image.resize({ width: Math.max(1, Math.round(width * scale)), height: Math.max(1, Math.round(height * scale)), quality: 'good' })
          : image;
      return small.toDataURL();
    },
  };
  ipcMain.handle('koda:pickFiles', guarded(() => pickFiles(attachmentDeps, vouched)));
  ipcMain.handle('koda:droppedFiles', guarded((sent: unknown) => droppedFiles(attachmentDeps, vouched, sent)));
  ipcMain.handle('koda:pastedImage', guarded((sent: unknown) => pastedImage(attachmentDeps, vouched, sent)));
  ipcMain.handle('koda:thumbnail', guarded((sent: unknown) => thumbnail(attachmentDeps, vouched, sent)));
  ipcMain.handle('koda:searchFiles', guarded((sent: unknown) => searchFiles(attachmentDeps, vouched, pickedFolders, sent)));
  // Side chats: made and deleted here (`side-chat.ts`).
  const sideChats = new SideChats();
  if (TEST) (globalThis as { kodaTestSideChats?: SideChats }).kodaTestSideChats = sideChats;
  const sideDeps = { request: (method: string, params: unknown) => conn.request(method, params) };
  ipcMain.handle('koda:startSideChat', guarded((sent: unknown) => sideChats.start(sideDeps, sent)));
  ipcMain.handle('koda:closeSideChat', guarded((sent: unknown) => sideChats.close(sideDeps, sent)));
  // Quitting deletes the side chats still open, as the TUI deletes its
  // side conversation when it quits; a server that doesn't answer within
  // two seconds keeps them, unlisted, and the app quits anyway.
  let sideChatsClosed = false;
  app.on('before-quit', (event) => {
    if (sideChatsClosed || sideChats.size === 0) return;
    event.preventDefault();
    sideChatsClosed = true;
    const late = new Promise((resolve) => setTimeout(resolve, 2000));
    void Promise.race([sideChats.closeAll(sideDeps), late]).finally(() => app.quit());
  });
  // The Terminal pane's shells (`terminal.ts`), run by the server.
  const terminals = new Terminals();
  const terminalDeps: TerminalDeps = {
    ...folderDeps,
    shell: process.env.SHELL || '/bin/zsh',
    exited: (processId, exitCode) => win?.webContents.send('koda:terminalExited', { processId, exitCode }),
    confirmUnsandboxed: async (folder, none) => {
      if (!win) return false;
      const answer = await dialog.showMessageBox(win, {
        type: 'warning',
        message: 'Open a terminal outside Koda\'s sandbox?',
        detail: `The shell runs as you in ${folder}: it can change any file you can and reach the network. ${none ? 'Koda has no sandbox here.' : "Terminals otherwise run in Koda's sandbox, which lets them write only in the thread's folder."}`,
        buttons: ['Open outside the sandbox', 'Cancel'],
        defaultId: 1,
        cancelId: 1,
      });
      return answer.response === 0;
    },
  };
  // The Browser pane's pages (`browser-views.ts`).
  const browsers = new BrowserViews(
    () => win,
    (state) => win?.webContents.send('koda:browserState', state),
    {
      stored: path.join(app.getPath('userData'), 'browser-storage.json'),
      partitions: path.join(app.getPath('sessionData'), 'Partitions'),
    },
    (keep) => win?.webContents.send('koda:browserKeepCookies', keep),
  );
  // A thread's shells, pages and side chat outlive its pane, as the
  // thread's own; archived or deleted, here or by another client, it takes
  // them with it.
  conn.on('messages', (batch: Array<{ method?: string; params?: { threadId?: unknown } }>) => {
    for (const message of batch) {
      const id = message.params?.threadId;
      if (typeof id !== 'string' || (message.method !== 'thread/archived' && message.method !== 'thread/deleted')) continue;
      void terminals.closeThread(terminalDeps, id);
      browsers.closeThread(id);
      void sideChats.closeThread(sideDeps, id);
    }
  });
  ipcMain.handle('koda:browserOpen', guarded((id: unknown, owner: unknown) => browsers.open(id, owner)));
  ipcMain.handle('koda:browserKeepCookies', guarded(() => browsers.keepCookies()));
  ipcMain.handle('koda:setBrowserKeepCookies', guarded((keep: unknown) => browsers.setKeepCookies(keep)));
  ipcMain.handle('koda:browserPlace', guarded((id: unknown, rect: unknown) => browsers.place(id, rect)));
  ipcMain.handle('koda:browserGo', guarded((id: unknown, url: unknown) => browsers.go(id, url)));
  ipcMain.handle('koda:browserAct', guarded((id: unknown, action: unknown) => browsers.act(id, action)));
  ipcMain.handle('koda:browserMenu', guarded((id: unknown, action: unknown, value: unknown) => browsers.menu(id, action, value)));
  ipcMain.handle('koda:browserClose', guarded((id: unknown) => browsers.close(id)));
  ipcMain.handle('koda:browserDetect', guarded(() => BrowserViews.detect()));
  ipcMain.handle('koda:browserImportProfiles', guarded(() => browsers.importProfiles()));
  ipcMain.handle('koda:browserImportSites', guarded((id: unknown, profile: unknown) => browsers.importSites(id, profile)));
  ipcMain.handle(
    'koda:browserImportRun',
    guarded((id: unknown, ticket: unknown, sites: unknown, keepSignedIn: unknown) => browsers.importRun(id, ticket, sites, keepSignedIn)),
  );
  ipcMain.handle('koda:browserImported', guarded((id: unknown) => browsers.imported(id)));
  ipcMain.handle('koda:browserRemoveImported', guarded((id: unknown, site: unknown) => browsers.removeImported(id, site)));
  // The Files pane: the thread's folder only (`files.ts`).
  ipcMain.handle('koda:filesList', guarded((sent: unknown) => listFolder(folderDeps, sent)));
  ipcMain.handle('koda:fileExists', guarded((sent: unknown) => fileExists(folderDeps, sent)));
  ipcMain.handle('koda:picture', guarded((sent: unknown) => pictureAt(folderDeps, sent)));
  ipcMain.handle('koda:openOutside', guarded((sent: unknown) => openOutside(folderDeps, sent)));
  ipcMain.handle('koda:noteNames', guarded((sent: unknown) => noteNames(folderDeps, sent)));
  ipcMain.handle('koda:fileRead', guarded((sent: unknown) => readFileIn(folderDeps, sent)));
  ipcMain.handle('koda:fileWrite', guarded((sent: unknown) => writeFileIn(folderDeps, sent)));
  ipcMain.handle('koda:instructions', guarded((sent: unknown) => readInstructions(folderDeps, sent)));
  ipcMain.handle('koda:saveInstructions', guarded((sent: unknown) => writeInstructions(folderDeps, sent)));
  const fileWatches = new FileWatches();
  ipcMain.handle('koda:filesWatch', guarded((sent: unknown) => fileWatches.watch(folderDeps, sent)));
  ipcMain.handle('koda:filesUnwatch', guarded((watchId: unknown) => fileWatches.unwatch(folderDeps, watchId)));
  ipcMain.handle('koda:terminalStart', guarded((sent: unknown) => terminals.start(terminalDeps, sent)));
  ipcMain.handle('koda:terminalWrite', guarded((sent: unknown) => terminals.write(terminalDeps, sent)));
  ipcMain.handle('koda:terminalResize', guarded((sent: unknown) => terminals.resize(terminalDeps, sent)));
  ipcMain.handle('koda:terminalClose', guarded((sent: unknown) => terminals.close(terminalDeps, sent)));
  ipcMain.handle('koda:openTerminal', guarded((sent: unknown) => openTerminalIn(folderDeps, sent)));
  ipcMain.handle(
    'koda:retry',
    guarded(() => {
      if (conn.status.state !== 'unreachable' && conn.status.state !== 'noKoda') return;
      void conn.open();
    }),
  );
  let relaunching = false;
  ipcMain.handle(
    'koda:relaunch',
    guarded(async () => {
      // Quitting can take a moment, and a second click would open two apps.
      if (relaunching) return;
      relaunching = true;
      // Koda was updated. With a newer `koda` installed, its `koda app` puts
      // the new app in place and opens it once this one has quit; otherwise
      // (a local build, say) the app on disk is already the new one.
      const installed = await updates.check(true);
      if (installed) openOnceQuit(installed.koda, process.pid, env);
      else app.relaunch();
      // Not `exit`, which closes no side chat and leaves the page no time to store what is written.
      app.quit();
    }),
  );

  // Claude's size the first time, then where it was left (`window-state.ts`).
  const stateFile = path.join(app.getPath('userData'), 'window-state.json');
  const workAreas = screen.getAllDisplays().map((d) => d.workArea);
  const opening = openingState(loadState(stateFile), workAreas, screen.getPrimaryDisplay().workArea);
  const smallest = minimumSize(workAreas);
  win = new BrowserWindow({
    ...opening.bounds,
    minWidth: smallest.width,
    minHeight: smallest.height,
    title: 'Koda',
    show: !TEST,
    // On a Mac the window has no title bar of its own: its buttons sit in the
    // app's top bar, beside the sidebar, Back and Forward buttons, as in
    // Claude Code's desktop app.
    ...(process.platform === 'darwin'
      ? { titleBarStyle: 'hiddenInset' as const, trafficLightPosition: { x: 16, y: 15 } }
      : {}),
    webPreferences: {
      preload: path.join(__dirname, '../preload/preload.js'),
      sandbox: true,
      contextIsolation: true,
      nodeIntegration: false,
      webSecurity: true,
      spellcheck: false,
    },
  });
  win.webContents.setWindowOpenHandler(({ url, frameName }) => {
    // A pane popped out into its own window (`paneWindow.ts`): a blank page
    // the app's page draws in, with no bridge or script of its own.
    if (url === 'about:blank' && frameName.startsWith('koda-pane-')) {
      return {
        action: 'allow',
        overrideBrowserWindowOptions: {
          width: 760,
          height: 560,
          minWidth: 360,
          minHeight: 240,
          show: !TEST,
          autoHideMenuBar: true,
          webPreferences: { sandbox: true, contextIsolation: true, nodeIntegration: false, webSecurity: true, spellcheck: false },
        },
      };
    }
    // A link opens in the browser, an event in Calendar and an email in Mail; never file: or another app's.
    if (opensOutside(url)) void shell.openExternal(url);
    return { action: 'deny' };
  });
  win.webContents.on('will-navigate', (event, url) => {
    if (!url.startsWith(ORIGIN + '/')) event.preventDefault();
  });
  // A page that loads again, or whose process ends, can't close what the
  // last one opened: it goes here (`page-reset.ts`). A page that ended
  // without being asked to is offered again, since the menu has no Reload.
  releaseWithPage(win.webContents, {
    release: () => {
      browsers.closeAll();
      dictation.stop();
      void terminals.closeAll(terminalDeps);
      void fileWatches.clear(folderDeps);
      void sideChats.closeAll(sideDeps);
      for (const other of BrowserWindow.getAllWindows()) if (other !== win) other.close();
    },
    crashed: (reason) => {
      if (!win || TEST) return;
      void dialog
        .showMessageBox(win, {
          type: 'error',
          message: 'Koda’s window stopped',
          detail: `Its page ended (${reason}). Your threads are kept by Koda’s server, and running turns go on; open the window again to see them.`,
          buttons: ['Open again', 'Quit'],
          defaultId: 0,
          cancelId: 1,
        })
        .then((answer) => (answer.response === 0 ? void win?.loadURL(`${ORIGIN}/index.html`).catch(() => {}) : app.quit()));
    },
  });
  // A popped-out pane's window goes nowhere and opens nothing but web links
  // in the browser; it closes with the app's window.
  win.webContents.on('did-create-window', (child) => {
    if (TEST) child.showInactive();
    child.webContents.setWindowOpenHandler(({ url }) => {
      if (opensOutside(url)) void shell.openExternal(url);
      return { action: 'deny' };
    });
    child.webContents.on('will-navigate', (event) => event.preventDefault());
  });
  // Nobody can see that it listens.
  const outOfSight = () => win?.webContents.send('koda:outOfSight');
  win.on('hide', outOfSight);
  win.on('minimize', outOfSight);
  // Full screen has no window buttons: the page gives their room back.
  win.on('enter-full-screen', () => win?.webContents.send('koda:fullScreen', true));
  win.on('leave-full-screen', () => win?.webContents.send('koda:fullScreen', false));
  if (opening.maximized) win.maximize();
  // Its size and place when maximized are kept too, for when it is restored.
  win.on('close', (event) => {
    if (!win) return;
    if (!win.isFullScreen()) saveState(stateFile, { bounds: win.getNormalBounds(), maximized: win.isMaximized() });
    // On a Mac the app goes on without its window, as Claude Code's does, so
    // that scheduled jobs can still notify; the Dock brings it back as it
    // was. Cmd+Q quits.
    if (quitting || process.platform !== 'darwin') return;
    event.preventDefault();
    // Panes in windows of their own go back into it.
    for (const other of BrowserWindow.getAllWindows()) if (other !== win) other.close();
    // Hidden in full screen, a window leaves its black space behind.
    if (win.isFullScreen()) {
      win.once('leave-full-screen', () => win?.hide());
      win.setFullScreen(false);
    } else win.hide();
  });
  win.on('closed', () => {
    win = null;
    for (const other of BrowserWindow.getAllWindows()) other.close();
  });
  if (TEST) win.showInactive();
  await win.loadURL(`${ORIGIN}/index.html`);
  // Look for a newer Koda at start, when the window comes to the front (at
  // most every ten seconds) and every hour. Tests look only when they ask: the
  // machine's own `koda` mustn't decide what they see.
  if (!TEST) {
    win.on('focus', () => void updates.check());
    setInterval(() => void updates.check(true), UPDATE_CHECK_MS).unref();
    void updates.check(true);
  }
  await conn.open();
}

app.on('before-quit', () => (quitting = true));
// The Dock's icon, with the window closed.
app.on('activate', () => {
  if (win && !win.isVisible()) TEST ? win.showInactive() : win.show();
});
app.on('window-all-closed', () => app.quit());
app.on('will-quit', () => connection?.close());
main().catch((error) => {
  process.stderr.write(`koda-desktop: ${(error as Error).stack}\n`);
  app.exit(1);
});
