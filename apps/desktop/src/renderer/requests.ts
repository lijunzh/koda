// What the server is waiting on the user for: tool approvals, the model's
// questions, the loop cap and MCP servers' requests. They come as requests
// with an id; one answered anywhere (this window, another, the TUI) is
// withdrawn with `serverRequest/resolved`, and opening a thread sends again
// those still waiting.
import type {
  LoopCapParams,
  McpServerElicitationRequestParams,
  FolderAccessRequest,
  MacAppReading,
  MacAppsRequest,
  ThreadMessageRequest,
  ToolCallApprovalParams,
  ToolCallApprovalResponse,
  UserInputParams,
} from '../protocol/types.gen';
import type { RpcMessage } from './bridge';

export type Pending =
  | { id: number | string; method: 'item/toolCall/requestApproval'; params: ToolCallApprovalParams }
  | { id: number | string; method: 'item/tool/requestUserInput'; params: UserInputParams }
  | { id: number | string; method: 'turn/loopCap/requestDecision'; params: LoopCapParams }
  | { id: number | string; method: 'mcpServer/elicitation/request'; params: McpServerElicitationRequestParams };

const METHODS = new Set<string>([
  'item/toolCall/requestApproval',
  'item/tool/requestUserInput',
  'turn/loopCap/requestDecision',
  'mcpServer/elicitation/request',
]);

/** What Esc answers an MCP server's request: a page it asks you to open is declined and a form cancelled, as in Codex and the TUI. */
export function elicitationEscape(params: Pick<McpServerElicitationRequestParams, 'url'>): { action: 'decline' | 'cancel' } {
  return { action: params.url ? 'decline' : 'cancel' };
}

/** The requests still waiting after `batch`, in the order they came. */
export function withRequests(pending: readonly Pending[], batch: readonly RpcMessage[]): readonly Pending[] {
  let next: Pending[] | null = null;
  const edit = () => (next ??= pending.slice());
  for (const message of batch) {
    if (message.method && message.id !== undefined && METHODS.has(message.method)) {
      const current = next ?? pending;
      if (!current.some((p) => p.id === message.id)) edit().push(message as unknown as Pending);
    } else if (message.method === 'serverRequest/resolved') {
      const answered = (message.params as { requestId?: number | string } | undefined)?.requestId;
      const at = (next ?? pending).findIndex((p) => p.id === answered);
      if (at >= 0) edit().splice(at, 1);
    }
  }
  return next ?? pending;
}

/** Without request `id`, once this window answered it. */
export function without(pending: readonly Pending[], id: number | string): readonly Pending[] {
  return pending.filter((p) => p.id !== id);
}

/** Without those of thread `threadId`, which the window left: joining it again brings the ones that still wait. */
export function withoutThread(pending: readonly Pending[], threadId: string): readonly Pending[] {
  return pending.some((p) => p.params.threadId === threadId) ? pending.filter((p) => p.params.threadId !== threadId) : pending;
}

/** `batch` without what the server asked in thread `threadId`. */
export function unasked(batch: readonly RpcMessage[], threadId: string): RpcMessage[] {
  return batch.filter((m) => m.id === undefined || (m.params as { threadId?: string } | undefined)?.threadId !== threadId);
}

/** Whether `request` is asked before its call runs; a host is asked about while the command that reaches for it runs. */
export function asksBeforeCall(request: Pending): boolean {
  return request.method === 'item/toolCall/requestApproval' && !request.params.networkApprovalContext;
}

/** The requests of thread `threadId`. */
export function forThread(pending: readonly Pending[], threadId: string): Pending[] {
  return pending.filter((p) => p.params.threadId === threadId);
}

/**
 * A choice's label without the "(Recommended)" that the model ends it with,
 * and whether it did: the card shows a badge for it. The answer keeps the
 * label as the model wrote it.
 */
export function recommendation(label: string): { label: string; recommended: boolean } {
  const plain = label.replace(/\s*\(recommended\)\s*$/i, '');
  // One that says nothing else stays as it is.
  return plain && plain !== label ? { label: plain, recommended: true } : { label, recommended: false };
}

/** The last part of a folder's path, as a person names it. */
export function folderName(path: string): string {
  return path.split('/').filter(Boolean).pop() ?? path;
}

/** `names` as code in a sentence: `` `a`, `b` and `c` ``. */
function listed(names: readonly string[]): string {
  const code = names.map((name) => `\`${name}\``);
  return code.length < 2 ? code.join('') : `${code.slice(0, -1).join(', ')} and ${code[code.length - 1]}`;
}

/** Who runs a provider's models, for a person. */
const COMPANIES: Record<string, string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  gemini: 'Google',
  openrouter: 'OpenRouter',
  together: 'Together',
  fireworks: 'Fireworks',
  groq: 'Groq',
  mistral: 'Mistral',
  deepseek: 'DeepSeek',
  grok: 'xAI',
};

/**
 * What a message to another thread asks (`threadMessage`): the question, where
 * it goes and what reads it there (`model`, as the model menu calls it), and
 * whether that thread could open this one.
 */
export function messageQuestion(message: ThreadMessageRequest, model: string): { question: string; where: string; stays: string } {
  const name = `“${message.toThreadName}”`;
  const project = message.toProjectName;
  const starts = message.toThreadId == null;
  const question = message.toOtherProject
    ? `Send this to ${project ?? 'a thread outside this project'}?`
    : starts
      ? `Start the thread ${name}?`
      : `Send this to ${name}?`;
  const company = COMPANIES[message.modelProvider] ?? message.modelProvider;
  const runs = message.localModel ? 'a local model' : `${company}’s servers`;
  const thread = starts ? `Starts a new thread${message.toOtherProject ? ` there, ${name}` : ''}` : message.toOtherProject ? `Goes to the thread ${name}` : 'Goes to that thread';
  const where = `${thread}, on ${model} (${runs}), in ${message.mode === 'plan' ? 'Plan' : 'Auto'}`;
  const reader = message.toOtherProject && project ? project : 'That thread';
  return { question, where, stays: `The rest of this conversation. ${reader} ${message.canReadSender ? 'can open it' : 'can’t open it'}.` };
}

/**
 * What a closed file or folder asks (`folderAccess`): the question, what reads it
 * (`model`, as the model menu calls it), and the answers, each with how long it
 * lasts.
 */
export function folderQuestion(request: FolderAccessRequest, model: string): { question: string; goes: string; answers: FolderAnswer[] } {
  const count = request.paths.length;
  const what = count > 1 ? `${count} closed files` : request.paths[0]?.kind === 'folder' ? 'a closed folder' : 'a closed file';
  const them = count > 1 ? 'them' : 'it';
  const company = COMPANIES[request.modelProvider] ?? request.modelProvider;
  return {
    question: `Let this thread read ${what}?`,
    goes: `Goes to ${model}, ${request.localModel ? 'a local model' : `on ${company}’s servers`}`,
    answers: [
      { label: `Open ${them} once`, lasts: 'until this answer is done', decision: 'accept' },
      { label: `Open ${them} for this thread`, lasts: 'until you close it', decision: 'acceptForSession' },
      { label: `Keep ${them} closed`, lasts: null, decision: 'decline' },
    ],
  };
}

export interface FolderAnswer {
  label: string;
  /** How long it stays open. */
  lasts: string | null;
  decision: 'accept' | 'acceptForSession' | 'decline';
}

/** `names` as a person lists them: `Family, Home and Work`. */
function together(names: readonly string[]): string {
  return names.length < 2 ? names.join('') : `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}`;
}

/** What the Mac's apps are called. */
const APPS: Record<MacAppsRequest['app'], string> = { calendar: 'Calendar', mail: 'Mail', messages: 'Messages' };

/** Who gets the text, by its host where that isn't the provider's own; null if it stays with the user. */
const wentTo = ({ place, host, modelProvider }: Pick<MacAppsRequest, 'place' | 'host' | 'modelProvider'>) =>
  place === 'provider' ? (host ?? COMPANIES[modelProvider] ?? modelProvider) : null;

/**
 * What a thread's first read of one of the Mac's own apps asks (`macApps`): the
 * question, where the text goes, the answers, and what is behind Details (`model`, as
 * the model menu calls it). `leaves` is the company it goes to, if any.
 */
export function macAppsQuestion(request: MacAppsRequest, model: string): { question: string; leaves: string | null; goes: string; answers: MacAppsAnswer[]; details: { about: string; text: string }[] } {
  const leaves = wentTo(request);
  const app = APPS[request.app];
  const parts = request.app === 'calendar' ? 'calendar' : 'mail account';
  const what = request.names.length ? `the ${parts}${request.names.length === 1 ? '' : 's'} ${together(request.names)}` : 'all your conversations';
  const only = request.app === 'calendar' ? 'Koda can’t change anything.' : 'Koda can’t send or change anything.';
  const here = request.place === 'network' ? 'in your network' : 'on this Mac';
  return {
    question: `Let Koda read your ${app.toLowerCase()}?`,
    leaves,
    goes: leaves ? `Sent to ${leaves}` : `Stays ${here}`,
    answers: [
      { say: 'Allow in', mark: 'this thread', description: 'Other threads ask you first', decision: 'acceptForSession' },
      { say: 'Allow in', mark: 'all threads', description: `Koda doesn’t ask about ${app} again`, decision: 'acceptAlways' },
      { mark: 'Don’t allow', then: 'in any thread', description: `Turns ${app} off. Turn it back on in Settings > Mac apps`, decision: 'declineAlways' },
    ],
    details: [
      { about: 'What it can read:', text: `${what}. ${only}` },
      {
        about: 'Where it goes:',
        text: leaves
          ? `this thread runs on ${model}, so what Koda reads goes to ${leaves}, like the rest of the thread. Other threads can read it here too.`
          : `this thread’s model, ${model}, runs ${here}. If you switch the thread to a remote model, or a thread on one reads this thread, what was read goes there too.`,
      },
      ...(leaves ? [] : [{ about: 'All threads', text: 'includes threads on a remote model.' }]),
    ],
  };
}

/** An answer: `Allow in` **this thread**, with what tells it from the others marked. */
export interface MacAppsAnswer {
  say?: string;
  mark: string;
  then?: string;
  description: string;
  decision: 'acceptForSession' | 'acceptAlways' | 'declineAlways';
}

/** The days a read looked at: `Monday to Sunday` within a week, else their dates. */
function days(from: string, to: string): string {
  const [first, last] = [new Date(`${from}T12:00`), new Date(`${to}T12:00`)];
  // Rounded: a day is an hour shorter or longer where the clocks change.
  const near = Math.round((last.getTime() - first.getTime()) / (24 * 60 * 60 * 1000)) < 7;
  const year = first.getFullYear() === last.getFullYear() ? undefined : 'numeric';
  const day = (date: Date) => date.toLocaleDateString('en-US', near ? { weekday: 'long' } : { month: 'long', day: 'numeric', year });
  return from === to ? day(first) : `${day(first)} to ${day(last)}`;
}

/** What is counted of each. */
const UNITS: Record<MacAppReading['app'], string> = { calendar: 'event', mail: 'email', messages: 'conversation' };

/** A line on what was read from one of the Mac's apps: from where, how much, and who got it, if anyone. */
export interface ReadingLine {
  app: MacAppReading['app'];
  name: string;
  what: string;
  count: string;
  wentTo: string | null;
}

/**
 * What a row of work read from the Mac's apps, a line each. The emails read whole go
 * in the line of the search that found them, as a person thinks of one look at their mail.
 */
export function readingLines(readings: readonly MacAppReading[]): ReadingLine[] {
  const count = (n: number, one: string) => `${n} ${one}${n === 1 ? '' : 's'}`;
  const lines: ReadingLine[] = [];
  let search = null as { line: ReadingLine; found: number; read: number; names: string } | null;
  for (const reading of readings) {
    const { app, from, to, unanswered, unread, found } = reading;
    const names = together(reading.names);
    const went = wentTo(reading);
    if (app === 'mail' && found == null && search?.names === names && search.line.wentTo === went) {
      search.read += reading.count;
      search.line.count = `${search.found} found, ${search.read} read`;
      continue;
    }
    const whom = app !== 'messages' ? null : reading.with ? `with “${reading.with}”` : 'all conversations';
    const what = [names || whom, from && to ? days(from, to) : null, reading.search ? `“${reading.search}”` : null, unanswered ? 'not answered' : null, unread ? 'unread' : null].filter(Boolean).join(', ');
    const line: ReadingLine = { app, name: APPS[app], what, count: found != null ? `${found} found` : count(reading.count, UNITS[app]), wentTo: went };
    lines.push(line);
    if (app === 'mail') search = found != null ? { line, found, read: 0, names } : null;
  }
  return lines;
}

/** Whether only the user answers `request`, with nothing that covers the next one: a message to another thread, or something private. */
export function answeredByUserOnly(request: Pending | undefined): boolean {
  return request?.method === 'item/toolCall/requestApproval' && (request.params.threadMessage != null || request.params.folderAccess != null || request.params.macApps != null);
}

/** An answer to an approval: what it is, and what it does. Names stand in backticks. */
export interface ApprovalAnswer {
  label: string;
  description: string;
  response: ToolCallApprovalResponse;
}

/**
 * What an approval asks, and its answers in order. `marked` is the one
 * Cmd+Enter takes: the first, or none where Koda found a danger in the
 * command, which is then only approved on purpose.
 *
 * A network request is about its host, and a yes to it covers the thread:
 * for one connection only, a command that opens several would ask for each.
 */
export function approvalQuestion(params: ToolCallApprovalParams): {
  question: string;
  why?: string;
  answers: ApprovalAnswer[];
  marked: number;
} {
  const no: ApprovalAnswer = {
    label: 'No',
    description: `${params.agent ? params.agent.name : 'Koda'} goes on without it`,
    response: { decision: 'decline' },
  };
  const host = params.networkApprovalContext?.host;
  if (host) {
    const allow = (params.proposedNetworkPolicyAmendments ?? []).find((a) => a.action === 'allow' && a.host === host);
    const answers: ApprovalAnswer[] = [
      {
        label: params.allowForSession ? 'Yes, for this thread' : 'Yes',
        description: params.allowForSession ? 'Any command can reach it until the thread ends' : 'This once',
        response: { decision: params.allowForSession ? 'acceptForSession' : 'accept' },
      },
    ];
    if (allow) {
      answers.push({
        label: 'Yes, always',
        description: 'Any command in any thread, also to send something there. Settings > Permissions takes it back',
        response: { decision: { applyNetworkPolicyAmendment: { networkPolicyAmendment: allow } } },
      });
    }
    return { question: `Let Koda's commands reach ${host}?`, why: 'The command below asks for it.', answers: [...answers, no], marked: 0 };
  }

  const reading = params.reading;
  const answers: ApprovalAnswer[] = [];
  if (reading?.leaveOut) {
    answers.push({
      label: `Leave out ${reading.leaveOut}`,
      description: 'Koda asks again without it',
      response: { decision: { declineWithFeedback: { feedback: `Leave out ${reading.leaveOut}, and ask again for the rest.` } } },
    });
  }
  answers.push({
    label: reading?.yes ?? 'Yes',
    description: params.command ? 'This one command, this once' : 'This once',
    response: { decision: 'accept' },
  });
  const commands = params.sessionCommands ?? [];
  if (params.allowForSession) {
    const covered = commands.length ? `For ${listed(commands)}` : params.grantRoot ? `For every edit in \`${params.grantRoot}\`` : 'For the same call';
    const forced = commands.some((command) => command.startsWith('git push')) ? '. A forced push still asks' : '';
    answers.push({
      label: "Yes, and don't ask again this thread",
      description: covered + forced,
      response: { decision: 'acceptForSession' },
    });
    if (params.repository) {
      answers.push({
        label: `Yes, and don't ask again in ${folderName(params.repository)}`,
        description: `The same, in every thread. Settings > Permissions takes it back`,
        response: { decision: 'acceptForRepository' },
      });
    }
  }
  // What a scheduled job would be in its first line, its instructions under it.
  if (params.tool === 'ScheduleJob') {
    const [first, ...rest] = params.detail.split('\n');
    const description = first.startsWith('Run now') ? 'Once, whatever its schedule' : 'Its card can take it back';
    return {
      question: `${first}?`,
      why: rest.join('\n') || undefined,
      answers: [{ label: 'Yes', description, response: { decision: 'accept' } }, no],
      marked: 0,
    };
  }
  const fallback = params.outsideSandbox ? 'Run this outside the sandbox?' : params.command ? 'Run this command?' : params.detail;
  const danger = (reading?.lines ?? []).some((line) => line.tone === 'warning');
  return {
    question: params.question ?? fallback,
    why: params.reason ?? undefined,
    answers: [...answers, no],
    marked: danger ? -1 : 0,
  };
}

/** A form's fields, from the flat schema an MCP server asks with. */
export interface Field {
  name: string;
  title: string;
  kind: 'string' | 'number' | 'integer' | 'boolean' | 'enum';
  options: string[];
  required: boolean;
  description: string;
}

export function formFields(schema: unknown): Field[] {
  const s = (schema ?? {}) as { properties?: Record<string, Record<string, unknown>>; required?: string[] };
  return Object.entries(s.properties ?? {}).map(([name, p]) => {
    const options = Array.isArray(p.enum) ? (p.enum as unknown[]).map(String) : [];
    const type = String(p.type ?? 'string');
    const kind: Field['kind'] = options.length
      ? 'enum'
      : type === 'number' || type === 'integer' || type === 'boolean'
        ? type
        : 'string';
    return {
      name,
      title: typeof p.title === 'string' ? p.title : name,
      kind,
      options,
      required: (s.required ?? []).includes(name),
      description: typeof p.description === 'string' ? p.description : '',
    };
  });
}

/** A form's values typed as its schema says; `null` if a required one is missing or a number isn't one. */
export function formContent(fields: readonly Field[], values: Record<string, string | boolean>): Record<string, unknown> | null {
  const content: Record<string, unknown> = {};
  for (const field of fields) {
    const value = values[field.name];
    if (field.kind === 'boolean') {
      content[field.name] = Boolean(value);
      continue;
    }
    const text = typeof value === 'string' ? value.trim() : '';
    if (!text) {
      if (field.required) return null;
      continue;
    }
    if (field.kind === 'number' || field.kind === 'integer') {
      const n = Number(text);
      if (!Number.isFinite(n) || (field.kind === 'integer' && !Number.isInteger(n))) return null;
      content[field.name] = n;
    } else {
      content[field.name] = text;
    }
  }
  return content;
}
