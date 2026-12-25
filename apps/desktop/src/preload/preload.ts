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
  /** The sessions listed, with their titles, and those on screen: which a notification may be about. */
  setAttention: (sent: { sessions: Array<{ id: string; title: string }>; viewing: string[] }) =>
    ipcRenderer.invoke('koda:attention', sent),
  /** Called when a notification about a session is clicked. Returns a function that stops it. */
  onOpenSession: (listener: (id: string) => void) => {
    const handler = (_event: IpcRendererEvent, id: unknown) => typeof id === 'string' && listener(id);
    ipcRenderer.on('koda:openSession', handler);
    return () => ipcRenderer.removeListener('koda:openSession', handler);
  },
  /** Called with the server status whenever it changes. Returns a function that stops it. */
  onStatus: (listener: (status: unknown) => void) => {
    const handler = (_event: IpcRendererEvent, status: unknown) => listener(status);
    ipcRenderer.on('koda:status', handler);
    return () => ipcRenderer.removeListener('koda:status', handler);
  },
  /** Send a request; resolves with its result or rejects with why it failed or was refused. */
  request: (method: string, params: unknown) => ipcRenderer.invoke('koda:request', method, params),
  /** Answer a request the server sent, such as an approval. */
  respond: (id: number | string, result: unknown) => ipcRenderer.invoke('koda:respond', id, result),
  /** Replace an older server whose turns are running: `wait` for them, or `stop` them. */
  replaceServer: (turns: 'wait' | 'stop') => ipcRenderer.invoke('koda:replaceServer', turns),
  /** Ask the user for a folder in the system's dialog; resolves with it, or null if they cancelled. */
  pickFolder: () => ipcRenderer.invoke('koda:pickFolder'),
  /** What the session's working tree changes against the closest commit a remote has. */
  workingTreeDiff: (target: { sessionId: string }) => ipcRenderer.invoke('koda:workingTreeDiff', target),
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
  /** Files below a session's folder (or a new session's) that match `query`, for `@`. */
  searchFiles: (search: { sessionId?: string; folder?: string; query: string; box?: string }) =>
    ipcRenderer.invoke('koda:searchFiles', search),
  /** A new session in a folder the user picked or that has a session, on a provider the server lists. */
  startSession: (options: { folder: string; provider?: string; model?: string; worktree?: boolean }) =>
    ipcRenderer.invoke('koda:startSession', options),
  /** Whether a folder a session may start in is in a git repository, for the Worktree toggle. */
  isRepository: (folder: string) => ipcRenderer.invoke('koda:isRepository', folder),
  /** Archive a session; one whose worktree has changes asks first (`main/sessions.ts`). */
  archiveSession: (id: string) => ipcRenderer.invoke('koda:archiveSession', id),
  /** Delete a session once the user confirms; resolves with whether it was deleted. */
  deleteSession: (id: string) => ipcRenderer.invoke('koda:deleteSession', id),
  /** A side chat on a session: a fork the main process makes, with Codex's side instructions. */
  startSideChat: (target: { sessionId: string }) => ipcRenderer.invoke('koda:startSideChat', target),
  /** The Browser pane: a page per pane, laid over `rect` in the window (null hides it). */
  browserOpen: (id: string, owner: { sessionId: string; folder: string | null }) => ipcRenderer.invoke('koda:browserOpen', id, owner),
  /** Where the Browser keeps cookies: none (until quit), shared (per project) or session. */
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
  /** A folder's entries in the session's folder (`dir` relative to it). */
  filesList: (target: { sessionId: string; dir: string }) => ipcRenderer.invoke('koda:filesList', target),
  /** A file in the session's folder, as text when it is. */
  fileRead: (target: { sessionId: string; path: string }) => ipcRenderer.invoke('koda:fileRead', target),
  /** Save a file in the session's folder; with `base`, only while the file still has it (false if not). */
  fileWrite: (target: { sessionId: string; path: string; text: string; base?: string }) => ipcRenderer.invoke('koda:fileWrite', target),
  /** The instruction file of the session's folder, or the user's own, and a save of it. */
  instructions: (target: { sessionId: string; scope: 'folder' | 'personal' }) => ipcRenderer.invoke('koda:instructions', target),
  saveInstructions: (target: { sessionId: string; scope: 'folder' | 'personal'; file: string; text: string; base: string | null }) =>
    ipcRenderer.invoke('koda:saveInstructions', target),
  filesWatch: (target: { sessionId: string; path: string }) => ipcRenderer.invoke('koda:filesWatch', target),
  filesUnwatch: (watchId: string) => ipcRenderer.invoke('koda:filesUnwatch', watchId),
  /** A shell in the session's folder, sandboxed unless asked and confirmed; null if the user declined. */
  terminalStart: (target: { sessionId: string; unsandboxed?: boolean; size?: { rows: number; cols: number } }) =>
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
  closeSideChat: (target: { sessionId: string }) => ipcRenderer.invoke('koda:closeSideChat', target),
  /** Put a session in Auto (after the user confirms) or Plan; resolves with whether it changed. */
  setMode: (id: string, mode: 'auto' | 'plan') => ipcRenderer.invoke('koda:setMode', id, mode),
  /** The notes vault config.toml names, or null. */
  notesVault: () => ipcRenderer.invoke('koda:notesVault'),
  /** Ask the user for their notes vault in the system's dialog and save it; resolves with the vault now set. */
  pickNotesVault: () => ipcRenderer.invoke('koda:pickNotesVault'),
  /** Forget the notes vault; resolves with null. */
  clearNotesVault: () => ipcRenderer.invoke('koda:clearNotesVault'),
  /** Whether new sessions suggest the next prompt (config.toml's `prompt_suggestions`). */
  promptSuggestions: () => ipcRenderer.invoke('koda:promptSuggestions'),
  /** Turn prompt suggestions on or off; resolves with the setting now. */
  setPromptSuggestions: (on: boolean) => ipcRenderer.invoke('koda:setPromptSuggestions', on),
  /** Save the model new sessions start on (config.toml's model_provider, model, model_reasoning_effort). */
  saveDefaultModel: (choice: { provider: string; model: string; effort?: string | null }) => ipcRenderer.invoke('koda:saveDefaultModel', choice),
  /** Save the effort new sessions start with. */
  saveDefaultEffort: (effort: string | null) => ipcRenderer.invoke('koda:saveDefaultEffort', effort),
  /** What was typed, oldest first (Koda's history.jsonl, shared with the TUI). */
  history: () => ipcRenderer.invoke('koda:history'),
  /** Add what was typed to that history. */
  appendHistory: (entry: { sessionId: string; text: string }) => ipcRenderer.invoke('koda:appendHistory', entry),
  /** Where sessions compact, in tokens (config.toml's `model_auto_compact_token_limit`); null is Koda's own. */
  autoCompactLimit: () => ipcRenderer.invoke('koda:autoCompactLimit'),
  /** Set where sessions compact, or null for Koda's own; resolves with the setting now. */
  setAutoCompactLimit: (tokens: number | null) => ipcRenderer.invoke('koda:setAutoCompactLimit', tokens),
  /** The hosts allowed or refused for good (config.toml's `[sandbox.network.domains]`). */
  networkHosts: () => ipcRenderer.invoke('koda:networkHosts'),
  /** Forget a host; resolves with the hosts left. */
  removeNetworkHost: (host: string) => ipcRenderer.invoke('koda:removeNetworkHost', host),
  // Whether a second model answers approvals about commands in Auto.
  autoReview: () => ipcRenderer.invoke('koda:autoReview'),
  setAutoReview: (on: boolean) => ipcRenderer.invoke('koda:setAutoReview', on),
  // The commands that leave the sandbox without asking, by repository; forget one.
  allowedCommands: () => ipcRenderer.invoke('koda:allowedCommands'),
  removeAllowedCommand: (allowed: { repository: string; command: string }) => ipcRenderer.invoke('koda:removeAllowedCommand', allowed),
  /** Show a session's folder in Finder: where it works, or the notes vault. */
  /** Sign in to MCP server `name`: its page opens in the browser (`main/mcp.ts`). */
  mcpSignIn: (name: string) => ipcRenderer.invoke('koda:mcpSignIn', name),
  /** Store an API key for a provider, or `webSearch` (`main/keys.ts`). */
  setApiKey: (target: string, key: string) => ipcRenderer.invoke('koda:setApiKey', target, key),
  /** Forget a stored API key once the user confirms it; whether it was removed. */
  removeApiKey: (target: string) => ipcRenderer.invoke('koda:removeApiKey', target),
  /** Review what `/review`'s words name in the session (`main/review.ts`). */
  startReview: (sessionId: string, arg: string) => ipcRenderer.invoke('koda:startReview', sessionId, arg),
  revealFolder: (target: { sessionId: string; folder: 'project' | 'vault' }) =>
    ipcRenderer.invoke('koda:revealFolder', target),
  /** Open a terminal in a session's folder: where it works, or the notes vault. */
  openTerminal: (target: { sessionId: string; folder: 'project' | 'vault' }) =>
    ipcRenderer.invoke('koda:openTerminal', target),
  /** What Settings says the main process should do: send notifications, keep the computer awake. */
  setAppPrefs: (prefs: { notifications: boolean; keepAwake: boolean }) => ipcRenderer.invoke('koda:setAppPrefs', prefs),
  /** Try starting or joining the server again. */
  retry: () => ipcRenderer.invoke('koda:retry'),
  /** Quit and open the app again: after an update, the new one. */
  relaunch: () => ipcRenderer.invoke('koda:relaunch'),
  /** The version of a newer Koda installed since the app started, or null. */
  update: () => ipcRenderer.invoke('koda:update'),
  /** What the server said that belongs to no session, since it connected. */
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
