// What the page may ask Koda's server for. The server treats every client as
// the user (as Codex's does): `thread/start` can name an MCP server's
// command, `baseUrl` sends the stored key to that address, and the answer to
// an approval runs a command. So the main process checks each request from
// the page rather than passing it on, and anything not listed is refused.
//
// Grows with the app: a pull request that needs a method adds it here, with
// its checks and a test.

/** Methods the page may call with any parameters. */
const PAGE_METHODS: ReadonlySet<string> = new Set([
  'state/read',
  'thread/list',
  'thread/read',
  'thread/turns/list',
  'thread/name/set',
  // Archiving is undone with unarchive, so the page may ask for both
  // (archiving below, without discarding a worktree's changes); a delete,
  // which isn't, is the main process's to confirm.
  'thread/unarchive',
  'thread/goal/get',
  'thread/goal/set',
  'thread/goal/clear',
  'thread/compact/start',
  'thread/revert',
  // Allows one command, once, that the server offered: as an approval's yes.
  'thread/heldBack/answer',
  'thread/unsubscribe',
  'thread/backgroundTerminals/list',
  'thread/backgroundTerminals/read',
  'thread/backgroundTerminals/clean',
  'thread/backgroundTerminals/terminate',
  'thread/context/read',
  'turn/interrupt',
  'modelProvider/list',
  // Whether WebSearch has a key: a yes or no, never the key. Setting and
  // removing keys go through the main process (`main/keys.ts`).
  'webSearch/apiKey/read',
  'mcpServerStatus/list',
  // The `/mcp` dialog: start the configured servers again (from the user's
  // own config), and forget a server's sign-in.
  'config/mcpServer/reload',
  'mcpServer/oauth/logout',
  'agent/list',
  'skills/list',
  // The scheduled jobs, and taking back what the model did to one: the server
  // goes by its own record of that, so nothing of the page's gets in.
  'job/list',
  // The projects, their order, and which one a thread is in. What a project
  // is made of goes through the main process (`main/projects.ts`).
  'project/list',
  'project/move',
  'thread/metadata/update',
  'job/undo',
  'job/runs/list',
  'job/run',
]);

/** Methods the page may call when its parameters pass a check. */
const CHECKED: Record<string, (params: Record<string, unknown>) => string | null> = {
  // Discarding a worktree's uncommitted changes can't be undone: the main
  // process asks first (`archiveThread` in `main/threads.ts`).
  'thread/archive': (params) =>
    params.discardWorktreeChanges === undefined ? null : "discarding a worktree's changes is the main process's to confirm",
  // `baseUrl` would send the provider's stored key to that address.
  'model/list': (params) => (params.baseUrl === undefined ? null : 'model/list takes no baseUrl from the page'),
  // Opening a thread by its id alone: the server opens it in the folder it
  // was started in. A `cwd` would move where its commands may write, and
  // `config`, `baseUrl` or `approvalPolicy` would change what it runs with.
  'thread/resume': (params) => {
    const extra = Object.keys(params).filter((key) => key !== 'threadId');
    if (extra.length) return `thread/resume takes only threadId from the page, not ${extra.join(', ')}`;
    return typeof params.threadId === 'string' ? null : 'thread/resume needs a threadId';
  },
};

/**
 * Why a prompt from the page can't go: only typed text for now. Images,
 * mentioned files and skills come with checks of their own (a mentioned
 * file must be in the thread's folder).
 */
/** The paths the main process handed the page to attach (`attachments.ts`). */
interface Attachable {
  has(path: unknown): boolean;
}

/**
 * Why a prompt's `input` may not go, or `null`. Text goes as typed, with
 * whether the user typed or dictated it, and a skill picked with `/` or `$` by its name. An
 * attached file goes as a `localImage` (an image) or a `mention` (anything
 * else), and only for a path the main process handed the page: the server
 * reads it on this computer and sends it to the model, so a made-up path
 * could send any file the user can read.
 */
function promptRefusal(
  method: string,
  params: Record<string, unknown>,
  keys: readonly string[],
  attachable: Attachable,
): string | null {
  const extra = Object.keys(params).filter((key) => !keys.includes(key));
  if (extra.length) return `${method} takes ${keys.join(', ')} from the page, not ${extra.join(', ')}`;
  if (typeof params.threadId !== 'string') return `${method} needs a threadId`;
  const input = params.input;
  if (!Array.isArray(input) || input.length === 0) return `${method} needs input`;
  for (const part of input) {
    const p = (part ?? {}) as Record<string, unknown>;
    const fields = Object.keys(p).sort().join(',');
    if (p.type === 'text') {
      const { type, text, typed = false, dictated = false, ...more } = p;
      const plain = typeof typed === 'boolean' && typeof dictated === 'boolean' && !Object.keys(more).length;
      if (typeof text !== 'string' || !plain) return `${method}: a text part is its text`;
    } else if (p.type === 'localImage' || p.type === 'mention') {
      const want = p.type === 'mention' ? 'name,path,type' : 'path,type';
      if (fields !== want || (p.type === 'mention' && typeof p.name !== 'string')) {
        return `${method}: a ${p.type} part is ${want.replace(',type', '').replace(',', ' and ')}`;
      }
      if (!attachable.has(p.path)) return `${method} attaches only files the app picked, saw dropped or found`;
    } else if (p.type === 'skill') {
      // The server loads a skill by its name, from its own list of the ones
      // a person may pick; the path is never read.
      if (fields !== 'name,path,type' || typeof p.name !== 'string' || typeof p.path !== 'string') {
        return `${method}: a skill part is name and path`;
      }
    } else {
      return `${method} takes text, attached files and skills from the page`;
    }
  }
  return null;
}

// A thread's model and effort may change from the page, and its mode may
// go down to Plan; raising it to Auto lets Koda edit and run commands
// without asking, so that goes through the main process, which asks first
// (`setMode` in threads.ts).
CHECKED['thread/settings/update'] = (params) => {
  const extra = Object.keys(params).filter((key) => !['threadId', 'model', 'effort', 'mode'].includes(key));
  if (extra.length) return `thread/settings/update takes threadId, model, effort and mode, not ${extra.join(', ')}`;
  if (typeof params.threadId !== 'string') return 'thread/settings/update needs a threadId';
  if (params.mode !== undefined && params.mode !== null && params.mode !== 'plan') {
    return 'the page may only change the mode to plan; Auto is confirmed by the app';
  }
  return null;
};

// A fork is a copy in the same folder with the same settings: the page names
// the thread, and nothing else.
CHECKED['thread/fork'] = (params) => {
  const extra = Object.keys(params).filter((key) => key !== 'threadId');
  if (extra.length) return `thread/fork takes only threadId from the page, not ${extra.join(', ')}`;
  return typeof params.threadId === 'string' ? null : 'thread/fork needs a threadId';
};

// Searching what was said in the stored threads: the page sends the text,
// whether to look in the archive instead, and how many to return, in which
// order. It reads no more than `thread/read` gives the page already; a
// search of tool output, or one narrowed some other way, isn't the page's
// to ask for until it has a use for it.
CHECKED['thread/search'] = (params) => {
  const keys = ['searchTerm', 'archived', 'limit', 'sortKey'];
  const extra = Object.keys(params).filter((key) => !keys.includes(key));
  if (extra.length) return `thread/search takes ${keys.join(', ')} from the page, not ${extra.join(', ')}`;
  return typeof params.searchTerm === 'string' ? null : 'thread/search needs a searchTerm';
};

// The switch on a job's page. The rest of a job is the main process's to change
// (`main/jobs.ts`), and so is removing one, which asks first.
CHECKED['job/update'] = (params) => {
  const extra = Object.keys(params).filter((key) => !['jobId', 'status'].includes(key));
  if (extra.length) return `job/update takes jobId and status from the page, not ${extra.join(', ')}`;
  return params.status === 'active' || params.status === 'paused' ? null : 'job/update makes a job active or pauses it';
};

/** The prompt checks, which need what the page may attach. */
const PROMPTS: Record<string, (params: Record<string, unknown>, attachable: Attachable) => string | null> = {
  // No `mode`: a turn can't raise its own trust; nor an `outputSchema`.
  'turn/start': (params, attachable) =>
    promptRefusal('turn/start', params, ['threadId', 'input', 'clientUserMessageId'], attachable),
  'turn/steer': (params, attachable) =>
    promptRefusal('turn/steer', params, ['threadId', 'expectedTurnId', 'input', 'clientUserMessageId'], attachable),
};

/** Every method the relay knows: for the test that each still exists in the protocol. */
export const RELAYED_METHODS: readonly string[] = [...PAGE_METHODS, ...Object.keys(CHECKED), ...Object.keys(PROMPTS)];

/** Nothing may be attached: for callers with no attachments. */
const NOTHING: Attachable = { has: () => false };

/** Why the page may not send `method` with `params`, or `null` if it may. */
export function refusal(method: unknown, params: unknown, attachable: Attachable = NOTHING): string | null {
  if (typeof method !== 'string') return 'not a method name';
  if (params !== undefined && (typeof params !== 'object' || params === null || Array.isArray(params))) {
    return `${method}: params must be an object`;
  }
  if (PAGE_METHODS.has(method)) return null;
  const prompt = PROMPTS[method];
  if (prompt) return prompt((params ?? {}) as Record<string, unknown>, attachable);
  const check = CHECKED[method];
  if (check) return check((params ?? {}) as Record<string, unknown>);
  return `${method} isn't open to the page`;
}
