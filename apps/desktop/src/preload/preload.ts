// The only bridge between the page and the main process. The page gets these
// functions and no Node or Electron object (sandbox and context isolation
// on); the main process checks every call (`src/main/relay.ts`).
import { contextBridge, ipcRenderer, type IpcRendererEvent, webUtils } from 'electron';

contextBridge.exposeInMainWorld('koda', {
  /** The system the app runs on: on a Mac the window's buttons sit in the app's own top bar. */
  platform: process.platform,
  /** Called when the window goes full screen or leaves it. Returns a function that stops it. */
  onFullScreen: (listener: (full: boolean) => void) => {
    const handler = (_event: IpcRendererEvent, full: boolean) => listener(full === true);
    ipcRenderer.on('koda:fullScreen', handler);
    return () => ipcRenderer.removeListener('koda:fullScreen', handler);
  },
  /** Where the server is and whether it runs this app's version. */
  status: () => ipcRenderer.invoke('koda:status'),
  /** The threads listed, with their titles, and those on screen: which a notification may be about. */
  setAttention: (sent: { threads: Array<{ id: string; title: string }>; viewing: string[] }) =>
    ipcRenderer.invoke('koda:attention', sent),
  /** Called when a notification about a thread is clicked. Returns a function that stops it. */
  onOpenThread: (listener: (id: string) => void) => {
    const handler = (_event: IpcRendererEvent, id: unknown) => typeof id === 'string' && listener(id);
    ipcRenderer.on('koda:openThread', handler);
    return () => ipcRenderer.removeListener('koda:openThread', handler);
  },
  /** Called with the server status whenever it changes. Returns a function that stops it. */
  onStatus: (listener: (status: unknown) => void) => {
    const handler = (_event: IpcRendererEvent, status: unknown) => listener(status);
    ipcRenderer.on('koda:status', handler);
    return () => ipcRenderer.removeListener('koda:status', handler);
  },
  /** Make a scheduled job, or change the one of `id`; resolves with it. Auto may ask first. */
  saveJob: (job: object) => ipcRenderer.invoke('koda:saveJob', job),
  /** Remove a scheduled job, asking first; whether it was removed. */
  deleteJob: (id: string) => ipcRenderer.invoke('koda:deleteJob', id),
  saveProject: (project: object) => ipcRenderer.invoke('koda:saveProject', project),
  deleteProject: (id: string) => ipcRenderer.invoke('koda:deleteProject', id),
  /** Called when a notification about a scheduled job is clicked. Returns a function that stops it. */
  onOpenJob: (listener: (id: string) => void) => {
    const handler = (_event: IpcRendererEvent, id: unknown) => typeof id === 'string' && listener(id);
    ipcRenderer.on('koda:openJob', handler);
    return () => ipcRenderer.removeListener('koda:openJob', handler);
  },
  /** Whether Koda's server can be made to start at login, which it doesn't yet. */
  canStartAtLogin: () => ipcRenderer.invoke('koda:canStartAtLogin'),
  startAtLogin: () => ipcRenderer.invoke('koda:startAtLogin'),
  /** Send a request; resolves with its result or rejects with why it failed or was refused. */
  request: (method: string, params: unknown) => ipcRenderer.invoke('koda:request', method, params),
  /** Answer a request the server sent, such as an approval. */
  respond: (id: number | string, result: unknown) => ipcRenderer.invoke('koda:respond', id, result),
  /** Replace an older server whose turns are running: `wait` for them, or `stop` them. */
  replaceServer: (turns: 'wait' | 'stop') => ipcRenderer.invoke('koda:replaceServer', turns),
  /** Ask the user for a folder in the system's dialog; resolves with it, or null if they cancelled. */
  pickFolder: () => ipcRenderer.invoke('koda:pickFolder'),
  /** What the thread's working tree changes against the closest commit a remote has. */
  workingTreeDiff: (target: { threadId: string }) => ipcRenderer.invoke('koda:workingTreeDiff', target),
  /** A pull request's title, state and checks, by its address on github.com. */
  pullRequest: (url: string) => ipcRenderer.invoke('koda:pullRequest', url),
  /** Ask the user for files to attach in the system's dialog; resolves with them, none if they cancelled. */
  pickFiles: () => ipcRenderer.invoke('koda:pickFiles'),
  /**
   * Files dropped on the page, to attach. Their paths are read here, from the
   * `File`s the system put in the drop: a `File` the page made has none.
   */
  droppedFiles: (files: File[]) =>
    ipcRenderer.invoke(
      'koda:droppedFiles',
      Array.from(files, (file) => webUtils.getPathForFile(file)),
    ),
  /** An image pasted into the prompt box, saved by the main process to attach. */
  pastedImage: (image: { type: string; bytes: Uint8Array }) => ipcRenderer.invoke('koda:pastedImage', image),
  /** A small picture of an attached image, as a data URL; null if it can't be read. */
  thumbnail: (file: string) => ipcRenderer.invoke('koda:thumbnail', file),
  /** Files below a thread's folder (or a new thread's) that match `query`, for `@`. */
  searchFiles: (search: { threadId?: string; folder?: string; query: string; box?: string }) =>
    ipcRenderer.invoke('koda:searchFiles', search),
  /** A new thread in a folder the user picked or that has a thread, on a provider the server lists. */
  startThread: (options: { folder: string; provider?: string; model?: string; worktree?: boolean; project?: string }) =>
    ipcRenderer.invoke('koda:startThread', options),
  /** Whether a folder a thread may start in is in a git repository, for the Worktree toggle. */
  isRepository: (folder: string) => ipcRenderer.invoke('koda:isRepository', folder),
  /** Archive a thread; one whose worktree has changes asks first (`main/threads.ts`). */
  archiveThread: (id: string) => ipcRenderer.invoke('koda:archiveThread', id),
  /** Delete a thread once the user confirms; resolves with whether it was deleted. */
  deleteThread: (id: string) => ipcRenderer.invoke('koda:deleteThread', id),
  /** A side chat on a thread: a fork the main process makes, with Codex's side instructions. */
  startSideChat: (target: { threadId: string }) => ipcRenderer.invoke('koda:startSideChat', target),
  /** The Browser pane: a page per pane, laid over `rect` in the window (null hides it). */
  browserOpen: (id: string, owner: { threadId: string; folder: string | null }) => ipcRenderer.invoke('koda:browserOpen', id, owner),
  /** Where the Browser keeps cookies: none (until quit), shared (per project) or thread. */
  browserKeepCookies: () => ipcRenderer.invoke('koda:browserKeepCookies'),
  setBrowserKeepCookies: (keep: string) => ipcRenderer.invoke('koda:setBrowserKeepCookies', keep),
  onBrowserKeepCookies: (listener: (keep: unknown) => void) => {
    const handler = (_event: IpcRendererEvent, keep: unknown) => listener(keep);
    ipcRenderer.on('koda:browserKeepCookies', handler);
    return () => ipcRenderer.removeListener('koda:browserKeepCookies', handler);
  },
  browserPlace: (id: string, rect: { x: number; y: number; width: number; height: number } | null) =>
    ipcRenderer.invoke('koda:browserPlace', id, rect),
  browserGo: (id: string, url: string) => ipcRenderer.invoke('koda:browserGo', id, url),
  browserAct: (id: string, action: 'back' | 'forward' | 'reload' | 'stop') => ipcRenderer.invoke('koda:browserAct', id, action),
  browserMenu: (id: string, action: string, value?: string) => ipcRenderer.invoke('koda:browserMenu', id, action, value),
  browserClose: (id: string) => ipcRenderer.invoke('koda:browserClose', id),
  browserDetect: () => ipcRenderer.invoke('koda:browserDetect'),
  /** Import cookies from the user's own browser into pane `id`'s browser, as Claude's "Import cookies…". */
  browserImportProfiles: () => ipcRenderer.invoke('koda:browserImportProfiles'),
  browserImportSites: (id: string, profile: string) => ipcRenderer.invoke('koda:browserImportSites', id, profile),
  browserImportRun: (id: string, ticket: string, sites: string[], keepSignedIn: boolean) =>
    ipcRenderer.invoke('koda:browserImportRun', id, ticket, sites, keepSignedIn),
  browserImported: (id: string) => ipcRenderer.invoke('koda:browserImported', id),
  browserRemoveImported: (id: string, site: string) => ipcRenderer.invoke('koda:browserRemoveImported', id, site),
  onBrowserState: (listener: (state: unknown) => void) => {
    const handler = (_event: IpcRendererEvent, state: unknown) => listener(state);
    ipcRenderer.on('koda:browserState', handler);
    return () => ipcRenderer.removeListener('koda:browserState', handler);
  },
  /** A folder's entries in the thread's folder (`dir` relative to it). */
  filesList: (target: { threadId: string; dir: string }) => ipcRenderer.invoke('koda:filesList', target),
  /** Whether a path is a file in the thread's folder. */
  fileExists: (target: { threadId: string; path: string }) => ipcRenderer.invoke('koda:fileExists', target),
  /** Which state of a picture in the thread's folder there is to draw. */
  picture: (target: { threadId: string; path: string }) => ipcRenderer.invoke('koda:picture', target),
  /** Open a file of the thread's folder in its own app, or show it in Finder. */
  openOutside: (target: { threadId: string; path: string }) => ipcRenderer.invoke('koda:openOutside', target),
  /** The files that links in the note at `path` can name. */
  noteNames: (target: { threadId: string; path: string }) => ipcRenderer.invoke('koda:noteNames', target),
  /** A file in the thread's folder, as text when it is. */
  fileRead: (target: { threadId: string; path: string }) => ipcRenderer.invoke('koda:fileRead', target),
  /** Save a file in the thread's folder; with `base`, only while the file still has it (false if not). */
  fileWrite: (target: { threadId: string; path: string; text: string; base?: string }) => ipcRenderer.invoke('koda:fileWrite', target),
  /** The instruction file of the thread's folder, or the user's own, and a save of it. */
  instructions: (target: { threadId: string; scope: 'folder' | 'personal' }) => ipcRenderer.invoke('koda:instructions', target),
  saveInstructions: (target: { threadId: string; scope: 'folder' | 'personal'; file: string; text: string; base: string | null }) =>
    ipcRenderer.invoke('koda:saveInstructions', target),
  filesWatch: (target: { threadId: string; path: string }) => ipcRenderer.invoke('koda:filesWatch', target),
  filesUnwatch: (watchId: string) => ipcRenderer.invoke('koda:filesUnwatch', watchId),
  /** A shell in the thread's folder, sandboxed unless asked and confirmed; null if the user declined. */
  terminalStart: (target: { threadId: string; unsandboxed?: boolean; size?: { rows: number; cols: number } }) =>
    ipcRenderer.invoke('koda:terminalStart', target),
  terminalWrite: (target: { processId: string; data: string }) => ipcRenderer.invoke('koda:terminalWrite', target),
  terminalResize: (target: { processId: string; size: { rows: number; cols: number } }) =>
    ipcRenderer.invoke('koda:terminalResize', target),
  terminalClose: (target: { processId: string }) => ipcRenderer.invoke('koda:terminalClose', target),
  /** Called when a terminal's shell ends. Returns a function that stops it. */
  onTerminalExited: (listener: (exit: { processId: string; exitCode: number | null }) => void) => {
    const handler = (_event: IpcRendererEvent, exit: { processId: string; exitCode: number | null }) => listener(exit);
    ipcRenderer.on('koda:terminalExited', handler);
    return () => ipcRenderer.removeListener('koda:terminalExited', handler);
  },
  /** Delete a side chat this window opened. */
  closeSideChat: (target: { threadId: string }) => ipcRenderer.invoke('koda:closeSideChat', target),
  /** Put a thread in Auto (after the user confirms) or Plan; resolves with whether it changed. */
  setMode: (id: string, mode: 'auto' | 'plan') => ipcRenderer.invoke('koda:setMode', id, mode),
  /** The notes vault config.toml names, or null. */
  notesVault: () => ipcRenderer.invoke('koda:notesVault'),
  /** Ask the user for their notes vault in the system's dialog and save it; resolves with the vault now set. */
  pickNotesVault: () => ipcRenderer.invoke('koda:pickNotesVault'),
  /** Forget the notes vault; resolves with null. */
  clearNotesVault: () => ipcRenderer.invoke('koda:clearNotesVault'),
  /** Whether new threads suggest the next prompt (config.toml's `prompt_suggestions`). */
  promptSuggestions: () => ipcRenderer.invoke('koda:promptSuggestions'),
  /** Turn prompt suggestions on or off; resolves with the setting now. */
  setPromptSuggestions: (on: boolean) => ipcRenderer.invoke('koda:setPromptSuggestions', on),
  /** Save the model new threads start on (config.toml's model_provider, model, model_reasoning_effort). */
  saveDefaultModel: (choice: { provider: string; model: string; effort?: string | null }) => ipcRenderer.invoke('koda:saveDefaultModel', choice),
  /** Save the effort new threads start with. */
  saveDefaultEffort: (effort: string | null) => ipcRenderer.invoke('koda:saveDefaultEffort', effort),
  /** What was typed, oldest first (Koda's history.jsonl, shared with the TUI). */
  history: () => ipcRenderer.invoke('koda:history'),
  /** Add what was typed to that history. */
  appendHistory: (entry: { threadId: string; text: string }) => ipcRenderer.invoke('koda:appendHistory', entry),
  /** Where threads compact, in tokens (config.toml's `model_auto_compact_token_limit`); null is Koda's own. */
  autoCompactLimit: () => ipcRenderer.invoke('koda:autoCompactLimit'),
  /** Set where threads compact, or null for Koda's own; resolves with the setting now. */
  setAutoCompactLimit: (tokens: number | null) => ipcRenderer.invoke('koda:setAutoCompactLimit', tokens),
  /** The hosts allowed or refused for good (config.toml's `[sandbox.network.domains]`). */
  networkHosts: () => ipcRenderer.invoke('koda:networkHosts'),
  /** Forget a host; resolves with the hosts left. */
  removeNetworkHost: (host: string) => ipcRenderer.invoke('koda:removeNetworkHost', host),
  /** The folders closed to every thread (config.toml's `[folder_access]`); add one, picked in the system's dialog; change one, or with null stop closing it, once the user confirms. Each resolves with the list now. */
  privateFolders: () => ipcRenderer.invoke('koda:privateFolders'),
  addPrivateFolder: () => ipcRenderer.invoke('koda:addPrivateFolder'),
  setPrivateFolder: (change: { path: string; access: string | null }) => ipcRenderer.invoke('koda:setPrivateFolder', change),
  /** What threads may read of the Mac's own apps (config.toml's `[mac_apps]`). Turning Calendar on has macOS ask, the first time; Mail needs Full Disk Access. Each resolves with how things stand now. */
  macApps: () => ipcRenderer.invoke('koda:macApps'),
  setMacAppOn: (change: { app: string; on: boolean }) => ipcRenderer.invoke('koda:setMacAppOn', change),
  chooseMacAppPart: (change: { app: string; id: string; name: string; more: string; chosen: boolean }) => ipcRenderer.invoke('koda:chooseMacAppPart', change),
  setMacAppsAsk: (ask: boolean) => ipcRenderer.invoke('koda:setMacAppsAsk', ask),
  /** Show the page of System Settings that says which programs may read an app's data. */
  openMacAppPrivacy: (app: string) => ipcRenderer.invoke('koda:openMacAppPrivacy', app),
  /** The same for one project's threads: what it opens of them, and closes more. */
  projectFolders: (projectId: string) => ipcRenderer.invoke('koda:projectFolders', projectId),
  addProjectFolder: (projectId: string) => ipcRenderer.invoke('koda:addProjectFolder', projectId),
  setProjectFolder: (change: { projectId: string; path: string; access: string }) => ipcRenderer.invoke('koda:setProjectFolder', change),
  // Whether a second model answers approvals about commands in Auto.
  autoReview: () => ipcRenderer.invoke('koda:autoReview'),
  setAutoReview: (on: boolean) => ipcRenderer.invoke('koda:setAutoReview', on),
  // The commands that leave the sandbox without asking, by repository; forget one.
  allowedCommands: () => ipcRenderer.invoke('koda:allowedCommands'),
  removeAllowedCommand: (allowed: { repository: string; command: string }) => ipcRenderer.invoke('koda:removeAllowedCommand', allowed),
  /** Show a thread's folder in Finder: where it works, or the notes vault. */
  /** Sign in to MCP server `name`: its page opens in the browser (`main/mcp.ts`). */
  mcpSignIn: (name: string) => ipcRenderer.invoke('koda:mcpSignIn', name),
  /** Store an API key for a provider, or `webSearch` (`main/keys.ts`). */
  setApiKey: (target: string, key: string) => ipcRenderer.invoke('koda:setApiKey', target, key),
  /** Forget a stored API key once the user confirms it; whether it was removed. */
  removeApiKey: (target: string) => ipcRenderer.invoke('koda:removeApiKey', target),
  /** Review what `/review`'s words name in the thread (`main/review.ts`). */
  startReview: (threadId: string, arg: string) => ipcRenderer.invoke('koda:startReview', threadId, arg),
  revealFolder: (target: { threadId: string; folder: 'project' | 'vault' }) =>
    ipcRenderer.invoke('koda:revealFolder', target),
  /** Open a terminal in a thread's folder: where it works, or the notes vault. */
  openTerminal: (target: { threadId: string; folder: 'project' | 'vault' }) =>
    ipcRenderer.invoke('koda:openTerminal', target),
  /** What Settings says the main process should do: send notifications, keep the computer awake. */
  setAppPrefs: (prefs: { notifications: boolean; keepAwake: boolean }) => ipcRenderer.invoke('koda:setAppPrefs', prefs),
  /** Whether speech can be turned into text here, and its model; null while that isn't known (`main/dictation.ts`). */
  dictationState: () => ipcRenderer.invoke('koda:dictationState'),
  onDictationState: (listener: (state: unknown) => void) => {
    const handler = (_: unknown, state: unknown) => listener(state);
    ipcRenderer.on('koda:dictationState', handler);
    return () => ipcRenderer.removeListener('koda:dictationState', handler);
  },
  /** Download the model for it, or go on with that; `onDictationState` says how far it is. */
  dictationDownload: () => ipcRenderer.invoke('koda:dictationDownload'),
  /** What came so far goes. */
  dictationCancelDownload: () => ipcRenderer.invoke('koda:dictationCancelDownload'),
  /** Begin dictation `id`, about a folder and a project of Koda's; resolves with whether the system lets the app use the microphone. */
  dictationStart: (id: number, about: { folder: string | null; projectId: string | null }) => ipcRenderer.invoke('koda:dictationStart', id, about),
  /** What the microphone heard next: 16 kHz, mono, 16-bit. */
  dictationAudio: (id: number, pcm: ArrayBuffer) => ipcRenderer.send('koda:dictationAudio', id, pcm),
  /** Everything was said: the final text comes to `onDictation`. */
  dictationFinish: (id: number) => ipcRenderer.invoke('koda:dictationFinish', id),
  dictationCancel: (id: number) => ipcRenderer.invoke('koda:dictationCancel', id),
  /** Called when the window was closed, and the app goes on, or minimized. */
  onOutOfSight: (listener: () => void) => {
    const handler = () => listener();
    ipcRenderer.on('koda:outOfSight', handler);
    return () => ipcRenderer.removeListener('koda:outOfSight', handler);
  },
  /** Called with what the recognizer said. Returns a function that stops it. */
  onDictation: (listener: (event: unknown) => void) => {
    const handler = (_event: IpcRendererEvent, event: unknown) => listener(event);
    ipcRenderer.on('koda:dictation', handler);
    return () => ipcRenderer.removeListener('koda:dictation', handler);
  },
  /** Open the system's settings where the microphone is allowed. */
  microphoneSettings: () => ipcRenderer.invoke('koda:microphoneSettings'),
  /** Try starting or joining the server again. */
  retry: () => ipcRenderer.invoke('koda:retry'),
  /** Quit and open the app again: after an update, the new one. */
  relaunch: () => ipcRenderer.invoke('koda:relaunch'),
  /** The version of a newer Koda installed since the app started, or null. */
  update: () => ipcRenderer.invoke('koda:update'),
  /** What the server said that belongs to no thread, since it connected. */
  serverNotes: () => ipcRenderer.invoke('koda:serverNotes'),
  /** Called with that version when one is found. Returns a function that stops it. */
  onUpdate: (listener: (version: string) => void) => {
    const handler = (_event: IpcRendererEvent, version: string) => listener(version);
    ipcRenderer.on('koda:update', handler);
    return () => ipcRenderer.removeListener('koda:update', handler);
  },
  /** Notifications and server requests, in batches, in order. Returns a function that stops it. */
  onMessages: (listener: (batch: unknown[]) => void) => {
    const handler = (_event: IpcRendererEvent, batch: unknown[]) => listener(batch);
    ipcRenderer.on('koda:messages', handler);
    return () => ipcRenderer.removeListener('koda:messages', handler);
  },
});
