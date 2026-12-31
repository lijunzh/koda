// Typed access to the preload bridge: method names and shapes come from the
// types generated from Koda's protocol schema.
import type { DictationResponse, FolderAccess } from '../protocol/types.gen';
import type { PrivateFolder, ProjectFolders } from '../main/private-folders';
import type { GitDiffToRemoteResponse, Job, JobRunsWith, JobSchedule, MacApp, MacAppsResponse, Methods, Project, ServerRequests, Thread, ThreadForkResponse } from '../protocol/types.gen';
import type { Attachment, FoundFile } from '../main/attachments';
import type { NoteNames, Picture, OpenedFile } from '../main/files';
import type { PullRequestAnswer } from '../main/pull-requests';
import type { DictationAbout, DictationEvent, MicrophoneAccess } from '../main/dictation';
import type { ServerStatus } from '../main/server';
import type { BrowserState, Viewport } from '../main/browser';
import type { KeepCookies } from '../main/browser-storage';
import type { ImportProfile, ImportResult, ImportSites } from '../main/browser-views';

export type { Attachment, FoundFile, ServerStatus };

export interface RpcMessage {
  jsonrpc: '2.0';
  id?: number | string;
  method?: string;
  params?: unknown;
}

/** A scheduled job as its form sends it. */
export interface JobForm {
  /** The job to change, sent with only what changes; without one, a new one. */
  id?: string;
  name?: string;
  prompt?: string;
  schedule?: JobSchedule;
  /** Empty for none. */
  until?: string;
  /** Not for a job that comes back to a thread. An effort goes with its model. */
  runsWith?: Partial<JobRunsWith>;
}

/** A project as its form and its settings send it: with an id, only what changes. */
export interface ProjectForm {
  id?: string;
  name?: string;
  /** Empty for none. */
  instructions?: string;
  /** The folder its threads start in. */
  folder?: string;
  icon?: string;
  color?: string;
  /** Whether other projects' threads may read this one's. */
  openToOthers?: boolean;
}

interface KodaBridge {
  platform: string;
  onFullScreen(listener: (full: boolean) => void): () => void;
  /** Which threads a notification may be about: those listed, and not those on screen. */
  setAttention(sent: { threads: Array<{ id: string; title: string; active: boolean }>; viewing: string[] }): Promise<void>;
  /** A notification about thread `id` was clicked. */
  onOpenThread(listener: (id: string) => void): () => void;
  /** Make a scheduled job, or change the one of `id`. */
  saveJob(job: JobForm): Promise<Job>;
  deleteJob(id: string): Promise<boolean>;
  /** Make a project, or change the one of `id`. */
  saveProject(project: ProjectForm): Promise<Project>;
  /** Remove a project, once the user confirmed it; whether it was. */
  deleteProject(id: string): Promise<boolean>;
  /** A notification about job `id` was clicked. */
  onOpenJob(listener: (id: string) => void): () => void;
  canStartAtLogin(): Promise<boolean>;
  startAtLogin(): Promise<void>;
  status(): Promise<ServerStatus>;
  onStatus(listener: (status: ServerStatus) => void): () => void;
  request(method: string, params: unknown): Promise<unknown>;
  respond(id: number | string, result: unknown): Promise<void>;
  onMessages(listener: (batch: RpcMessage[]) => void): () => void;
  pickFolder(): Promise<string | null>;
  /** Whether speech can be turned into text here, and its model; null while that isn't known. */
  dictationState(): Promise<DictationResponse | null>;
  onDictationState(listener: (state: DictationResponse) => void): () => void;
  /** Download the model for it, or go on with that; `onDictationState` says how far it is. */
  dictationDownload(): Promise<void>;
  /** What came so far goes. */
  dictationCancelDownload(): Promise<void>;
  dictationStart(id: number, about: DictationAbout): Promise<MicrophoneAccess>;
  dictationAudio(id: number, pcm: ArrayBuffer): void;
  dictationFinish(id: number): Promise<void>;
  dictationCancel(id: number): Promise<void>;
  /** The window was closed or minimized, and the app goes on without it. */
  onOutOfSight(listener: () => void): () => void;
  onDictation(listener: (event: DictationEvent) => void): () => void;
  /** Open the system's settings where the microphone is allowed. */
  microphoneSettings(): Promise<void>;
  workingTreeDiff(target: { threadId: string }): Promise<GitDiffToRemoteResponse>;
  /** A pull request on github.com, by its address, as `gh` reads it. */
  pullRequest(url: string): Promise<PullRequestAnswer>;
  pickFiles(): Promise<Attachment[]>;
  droppedFiles(files: File[]): Promise<Attachment[]>;
  pastedImage(image: { type: string; bytes: Uint8Array }): Promise<Attachment>;
  thumbnail(path: string): Promise<string | null>;
  searchFiles(search: { threadId?: string; folder?: string; query: string; box?: string }): Promise<FoundFile[]>;
  startThread(options: { folder: string; provider?: string; model?: string; worktree?: boolean; project?: string }): Promise<Thread>;
  /** Whether a folder a thread may start in is in a git repository. */
  isRepository(folder: string): Promise<boolean>;
  /** Archive a thread, asking first when its worktree has uncommitted changes; whether it was archived. */
  archiveThread(id: string): Promise<boolean>;
  deleteThread(id: string): Promise<boolean>;
  startSideChat(target: { threadId: string }): Promise<ThreadForkResponse>;
  closeSideChat(target: { threadId: string }): Promise<void>;
  /** Open a thread's Browser page; one it has already comes back as it was left. */
  browserOpen(id: string, owner: { threadId: string; folder: string | null }): Promise<(BrowserState & { viewport: Viewport }) | null>;
  browserKeepCookies(): Promise<KeepCookies>;
  setBrowserKeepCookies(keep: KeepCookies): Promise<void>;
  onBrowserKeepCookies(listener: (keep: KeepCookies) => void): () => void;
  browserPlace(id: string, rect: { x: number; y: number; width: number; height: number } | null): Promise<void>;
  browserGo(id: string, url: string): Promise<void>;
  browserAct(id: string, action: 'back' | 'forward' | 'reload' | 'stop'): Promise<void>;
  browserMenu(id: string, action: string, value?: string): Promise<void>;
  browserClose(id: string): Promise<void>;
  browserDetect(): Promise<string[]>;
  browserImportProfiles(): Promise<ImportProfile[]>;
  browserImportSites(id: string, profile: string): Promise<ImportSites>;
  browserImportRun(id: string, ticket: string, sites: string[], keepSignedIn: boolean): Promise<ImportResult>;
  browserImported(id: string): Promise<Array<{ site: string; at: string }>>;
  browserRemoveImported(id: string, site: string): Promise<Array<{ site: string; at: string }>>;
  onBrowserState(listener: (state: BrowserState) => void): () => void;
  filesList(target: { threadId: string; dir: string }): Promise<Array<{ name: string; path: string; kind: 'dir' | 'file' }>>;
  fileExists(target: { threadId: string; path: string }): Promise<boolean>;
  picture(target: { threadId: string; path: string }): Promise<Picture>;
  openOutside(target: { threadId: string; path: string }): Promise<'opened' | 'shown'>;
  noteNames(target: { threadId: string; path: string }): Promise<NoteNames>;
  fileRead(target: {
    threadId: string;
    path: string;
  }): Promise<OpenedFile>;
  /** Save a file; with `base`, only while the file on disk still has it: false, nothing written, if not. */
  fileWrite(target: { threadId: string; path: string; text: string; base?: string }): Promise<boolean>;
  /** The instruction file Koda reads in the thread's folder, or the user's own; `text` null when there is none. */
  instructions(target: { threadId: string; scope: 'folder' | 'personal' }): Promise<{
    file: string;
    text: string | null;
    readOnly: 'binary' | 'tooLarge' | null;
  }>;
  /** Save it while it still says `base` (null: isn't there); false, nothing written, if not. */
  saveInstructions(target: {
    threadId: string;
    scope: 'folder' | 'personal';
    file: string;
    text: string;
    base: string | null;
  }): Promise<boolean>;
  /** Watch a folder ('' is the thread's) or a file in the thread's folder; `fs/changed` comes with the id. */
  filesWatch(target: { threadId: string; path: string }): Promise<string>;
  filesUnwatch(watchId: string): Promise<void>;
  terminalStart(target: {
    threadId: string;
    unsandboxed?: boolean;
    size?: { rows: number; cols: number };
  }): Promise<{ processId: string; folder: string; sandboxed: boolean } | null>;
  terminalWrite(target: { processId: string; data: string }): Promise<void>;
  terminalResize(target: { processId: string; size: { rows: number; cols: number } }): Promise<void>;
  terminalClose(target: { processId: string }): Promise<void>;
  onTerminalExited(listener: (exit: { processId: string; exitCode: number | null }) => void): () => void;
  setMode(id: string, mode: 'auto' | 'plan'): Promise<boolean>;
  setAppPrefs(prefs: { notifications: boolean; keepAwake: boolean }): Promise<void>;
  notesVault(): Promise<string | null>;
  pickNotesVault(): Promise<string | null>;
  clearNotesVault(): Promise<string | null>;
  promptSuggestions(): Promise<boolean>;
  setPromptSuggestions(on: boolean): Promise<boolean>;
  /** Resolve with a note when a value given to this run wins over the saved one. */
  saveDefaultModel(choice: { provider: string; model: string; effort?: string | null }): Promise<string | null>;
  saveDefaultEffort(effort: string | null): Promise<string | null>;
  history(): Promise<string[]>;
  appendHistory(entry: { threadId: string; text: string }): Promise<void>;
  autoCompactLimit(): Promise<number | null>;
  setAutoCompactLimit(tokens: number | null): Promise<number | null>;
  networkHosts(): Promise<Array<{ host: string; permission: 'allow' | 'deny' }>>;
  removeNetworkHost(host: string): Promise<Array<{ host: string; permission: 'allow' | 'deny' }>>;
  privateFolders(): Promise<PrivateFolder[]>;
  addPrivateFolder(): Promise<PrivateFolder[]>;
  setPrivateFolder(change: { path: string; access: FolderAccess | null }): Promise<PrivateFolder[]>;
  macApps(): Promise<MacAppsResponse>;
  setMacAppOn(change: { app: MacApp; on: boolean }): Promise<MacAppsResponse>;
  chooseMacAppPart(change: { app: MacApp; id: string; name: string; more: string; chosen: boolean }): Promise<MacAppsResponse>;
  setMacAppsAsk(ask: boolean): Promise<MacAppsResponse>;
  openMacAppPrivacy(app: MacApp): Promise<void>;
  projectFolders(projectId: string): Promise<ProjectFolders>;
  addProjectFolder(projectId: string): Promise<ProjectFolders>;
  setProjectFolder(change: { projectId: string; path: string; access: FolderAccess }): Promise<ProjectFolders>;
  autoReview(): Promise<boolean>;
  setAutoReview(on: boolean): Promise<boolean>;
  allowedCommands(): Promise<Array<{ repository: string; command: string }>>;
  removeAllowedCommand(allowed: { repository: string; command: string }): Promise<Array<{ repository: string; command: string }>>;
  /** Sign in to MCP server `name`: its page opens in the browser. */
  mcpSignIn(name: string): Promise<void>;
  /** Store an API key for a provider's id, or `webSearch`. */
  setApiKey(target: string, key: string): Promise<void>;
  /** Forget a stored key once the user confirms it in a system dialog; whether it was removed. */
  removeApiKey(target: string): Promise<boolean>;
  /** Start a code review of what `/review`'s words name: the changes, a branch, a commit, or instructions. */
  startReview(threadId: string, arg: string): Promise<void>;
  revealFolder(target: { threadId: string; folder: 'project' | 'vault' }): Promise<void>;
  openTerminal(target: { threadId: string; folder: 'project' | 'vault' }): Promise<void>;
  replaceServer(turns: 'wait' | 'stop'): Promise<void>;
  retry(): Promise<void>;
  relaunch(): Promise<void>;
  update(): Promise<string | null>;
  /** What the server said that belongs to no thread, since it connected (`serverNotes.ts`). */
  serverNotes(): Promise<RpcMessage[]>;
  onUpdate(listener: (version: string) => void): () => void;
}

declare global {
  interface Window {
    koda: KodaBridge;
  }
}

/** Call a method of Koda's protocol, typed by its name. */
export function call<M extends keyof Methods>(
  method: M,
  params: Methods[M]['params'],
): Promise<Methods[M]['result']> {
  return window.koda.request(method, params) as Promise<Methods[M]['result']>;
}

/** Answer a request the server sent, typed by its method. */
export function answer<M extends keyof ServerRequests>(
  _method: M,
  id: number | string,
  result: ServerRequests[M]['result'],
): Promise<void> {
  return window.koda.respond(id, result);
}
