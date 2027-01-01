// A thread's transcript: its turns as the server sends them (stored turns
// from `thread/resume`, then live events), and the rows the window shows,
// in Claude Code's desktop app's three views (its docs: "Tool calls
// collapsed into summaries, with full text responses"):
//
// - Normal: lookups one after another (reads, searches, listings) are one
//   row in Claude Code's words, `Read 3 files, searched 2 patterns`, with no
//   output; other calls are a row each with their output folded to 5 lines
//   (and the last 5 when they failed); an edit shows its diff; thinking isn't
//   shown. A finished turn's steps stay as they are, as in Claude Code.
// - Thinking: the same, with the model's thinking where it came.
// - Verbose: every item and all its output.
//
// The grouping and wording are the TUI's (koda-tui's `tui_render.rs`).
import { INIT_PROMPT } from '../protocol/commands.gen';
import { SIDE_BOUNDARY } from '../protocol/side.gen';
import type {
  CommandAction,
  GoalVerdict,
  Item,
  JobChange,
  LoopGuardAction,
  McpServerStartupState,
  SentThreadMessage,
  Thread,
  Turn,
  HeldBackCommand,
} from '../protocol/types.gen';
import type { RpcMessage } from './bridge';
import { dictatedIn } from './dictatedText';

/** A prompt's text as it was typed: without the boundary a side chat's first one carries. */
export function withoutBoundary(text: string): string {
  return text.startsWith(SIDE_BOUNDARY) ? text.slice(SIDE_BOUNDARY.length).trimStart() : text;
}

/** An item and what the live events added: its times, a running command's output, its progress. */
export type ItemView = Item & {
  startedAtMs?: number;
  completedAtMs?: number;
  /**
   * The `InvokeAgent` call whose sub-agent made it. A sub-agent's turn is its
   * own thread's, as a Codex child thread's is; a blocking one's has the
   * call's id, and its items are shown under the call.
   */
  parentItemId?: string | null;
  /** A running command's output so far, from `item/toolCall/outputDelta`. */
  liveOutput?: string;
};

/**
 * Something the server said about the thread that isn't an item: a
 * warning, a retry, an error, the loop guard, the goal's check. The TUI
 * shows these as lines where they came; so does the window.
 */
export interface Notice {
  key: string;
  tone: 'warn' | 'error' | 'info' | 'ok';
  text: string;
  /** More, shown in the Verbose view only: a goal check's reason, as Claude Code shows it behind Ctrl+O. */
  detail?: string;
  /** A goal check, which the goal's indicator also shows. */
  goalCheck?: boolean;
  /** How many of the turn's items had come when it did: it shows after them. */
  afterItems: number;
}

export interface TurnView {
  id: string;
  status: Turn['status'];
  startedAt: number | null;
  durationMs: number | null;
  error: string | null;
  items: ItemView[];
  /** What the server said during it, live only: a resumed thread has none. */
  notices?: Notice[];
}

/** An MCP server's startup in this thread, as `mcpServer/startupStatus/updated` last said. */
export interface McpStartup {
  status: McpServerStartupState;
  error: string | null;
}

export interface TranscriptState {
  threadId: string;
  turns: TurnView[];
  /** What the server said between turns, with how many turns there were then. */
  notices?: (Notice & { afterTurns: number })[];
  /** The thread's MCP servers' startup, by name. */
  mcp?: Record<string, McpStartup>;
  /** The threads of the blocking sub-agents its `InvokeAgent` calls ran, by call. */
  agentThreads?: Record<string, string>;
  /** The next prompt the server suggested, after the turn it follows. */
  suggestion?: { turnId: string; text: string };
  /** The commands the second model held back that can still be allowed. */
  heldBack?: readonly HeldBackCommand[];
}

/**
 * The suggested next prompt, as Claude Code's: only while the turn it
 * follows is the last and has completed; a turn that starts ends it.
 */
export function suggestedPrompt(state: TranscriptState | null): string | null {
  const last = state?.turns.at(-1);
  const suggestion = state?.suggestion;
  return suggestion && last?.id === suggestion.turnId && last.status === 'completed' ? suggestion.text : null;
}

/**
 * The blocking sub-agents running in `state`'s turns: each `InvokeAgent`
 * call still running that isn't a background one, with its thread once
 * its turn there has started.
 */
export function runningAgents(state: TranscriptState): Array<{ call: ToolCall; threadId: string | null }> {
  return state.turns.flatMap((turn) =>
    turn.items.flatMap((item) =>
      item.type === 'toolCall' &&
      item.tool === 'InvokeAgent' &&
      item.status === 'inProgress' &&
      !item.parentItemId &&
      !(item.arguments as { run_in_background?: boolean } | null)?.run_in_background
        ? [{ call: item, threadId: state.agentThreads?.[item.id] ?? null }]
        : [],
    ),
  );
}

/** What `turn/loopGuard` says, in the TUI's words (`protocol_text::loop_guard`). */
export function loopGuardText(action: LoopGuardAction, detail: string): string {
  return action === 'feedback'
    ? `Loop detected: ${detail}. Asking the model to change course.`
    : `Loop guard: ${detail}. Stopping; the model may not be able to do this task. Try a stronger model, or send a follow-up to continue.`;
}

/** What `thread/goal/judged` says, in the TUI's words; its reason goes apart. */
export function goalVerdictText(verdict: GoalVerdict): string {
  return verdict === 'met' ? 'Goal check: met.' : verdict === 'notYet' ? 'Goal check: not met yet.' : 'Goal check: impossible.';
}

/** What `thread/goal/held` says, in the TUI's words. */
export function goalHeldText(turns: number): string {
  return `Goal on hold: ${turns} turns in a row ran no tool. It goes on after your next message, or /goal resume.`;
}

/** A running command's output kept for the window, at most. */
const LIVE_OUTPUT_CHARS = 64_000;

function turnView(turn: Turn, before?: TurnView): TurnView {
  return {
    id: turn.id,
    status: turn.status,
    startedAt: turn.startedAt ?? before?.startedAt ?? null,
    durationMs: turn.durationMs ?? before?.durationMs ?? null,
    error: turn.error?.message ?? null,
    // A turn's items as the server has them; the live ones if it sent none.
    items: turn.items?.length ? turn.items.map((item) => merge(item, before)) : (before?.items ?? []),
    notices: before?.notices,
  };
}

/** An item as stored or completed, keeping what the live events knew of it. */
function merge(item: Item, turn?: TurnView): ItemView {
  const live = turn?.items.find((i) => i.id === item.id);
  if (!live) return { ...item };
  return {
    ...item,
    startedAtMs: live.startedAtMs,
    completedAtMs: live.completedAtMs,
    parentItemId: live.parentItemId,
  };
}

/** The messages that add to an item's text or output so far. */
const DELTAS = new Set(['item/agentMessage/delta', 'item/reasoning/textDelta', 'item/toolCall/outputDelta']);

/**
 * `read`, a thread read while its turn runs (a running sub-agent's, whose
 * read has the items still open with their text so far), with `queued`,
 * the thread's messages that came while the read was on its way, laid
 * over it. A delta for an item the read already has may be in its text
 * already, so it is left out: the item's completion brings it whole. Every
 * other message replaces what it names, so one the read had says it again.
 */
export function overRead(read: TranscriptState, queued: readonly RpcMessage[]): TranscriptState {
  const known = new Set(read.turns.flatMap((turn) => turn.items.map((item) => item.id)));
  const rest = queued.filter(
    (m) => !(m.method && DELTAS.has(m.method) && known.has((m.params as { itemId?: string } | undefined)?.itemId ?? '')),
  );
  return withEvents(read, rest);
}

/** The transcript of a thread the server just opened. */
export function fromThread(thread: Thread): TranscriptState {
  return { threadId: thread.id, turns: (thread.turns ?? []).map((turn) => turnView(turn)) };
}

/** What a blocking sub-agent's thread sends that shows under its call. */
const SUB_AGENT_METHODS = new Set([
  'item/started',
  'item/completed',
  'item/agentMessage/delta',
  'item/reasoning/textDelta',
  'item/toolCall/outputDelta',
  'item/toolCall/progress',
]);

/** Apply this thread's events from `batch`, and its blocking sub-agents'; the same state if none was. */
export function withEvents(state: TranscriptState, batch: readonly RpcMessage[]): TranscriptState {
  let turns: TurnView[] | null = null;
  const edit = () => (turns ??= state.turns.slice());
  const find = (turnId: string) => (turns ?? state.turns).findIndex((t) => t.id === turnId);
  const turnFor = (turnId: string): number => {
    const at = find(turnId);
    if (at >= 0) return at;
    // A turn whose start this window didn't see (it joined mid-turn).
    edit().push({ id: turnId, status: 'inProgress', startedAt: null, durationMs: null, error: null, items: [] });
    return edit().length - 1;
  };
  const changeItem = (turnId: string, itemId: string, change: (item: ItemView | undefined) => ItemView) => {
    const at = turnFor(turnId);
    const all = edit();
    const turn = all[at];
    const items = turn.items.slice();
    const index = items.findIndex((i) => i.id === itemId);
    const next = change(index >= 0 ? items[index] : undefined);
    if (index >= 0) items[index] = next;
    else items.push(next);
    all[at] = { ...turn, items };
  };

  let notices: TranscriptState['notices'] | null = null;
  let mcp: TranscriptState['mcp'] | null = null;
  let agentThreads: Record<string, string> | null = null;
  let suggestion: TranscriptState['suggestion'] | null = null;
  let heldBack: TranscriptState['heldBack'] | null = null;
  /** A notice on turn `turnId`, after the items it has so far. */
  const turnNotice = (turnId: string, tone: Notice['tone'], text: string, more: Partial<Notice> = {}) => {
    const at = turnFor(turnId);
    const all = edit();
    const turn = all[at];
    const had = turn.notices ?? [];
    const notice = { key: `${turn.id}-notice-${had.length}`, tone, text, afterItems: turn.items.length, ...more };
    all[at] = { ...turn, notices: [...had, notice] };
  };
  /** A notice for the running turn, or between turns when none runs. */
  const threadNotice = (tone: Notice['tone'], text: string) => {
    const all = turns ?? state.turns;
    const last = all.at(-1);
    if (last?.status === 'inProgress') return turnNotice(last.id, tone, text);
    notices ??= (state.notices ?? []).slice();
    notices.push({ key: `thread-notice-${notices.length}`, tone, text, afterItems: 0, afterTurns: all.length });
  };

  for (const message of batch) {
    const p = message.params as Record<string, unknown> | undefined;
    if (!p) continue;
    let turnId = p.turnId as string;
    // A blocking sub-agent's turn, in its own thread: its turn has the
    // id of the `InvokeAgent` call that started it, and its items go
    // under that call, in the turn the call is in.
    let agentCall: string | null = null;
    if (p.threadId !== state.threadId) {
      if (!message.method || !SUB_AGENT_METHODS.has(message.method)) continue;
      const at = (turns ?? state.turns).findIndex((t) => t.items.some((i) => i.id === turnId && i.type === 'toolCall'));
      if (at < 0) continue;
      agentCall = turnId;
      turnId = (turns ?? state.turns)[at].id;
      if (state.agentThreads?.[agentCall] !== p.threadId && agentThreads?.[agentCall] !== p.threadId) {
        agentThreads ??= { ...(state.agentThreads ?? {}) };
        agentThreads[agentCall] = p.threadId as string;
      }
    }
    switch (message.method) {
      // A retry is said as it happens; an error that ends a turn also ends
      // it failed, whose line says the same once.
      case 'error': {
        const text = (p.error as { message: string }).message;
        if (p.willRetry) {
          if (turnId) turnNotice(turnId, 'warn', text);
          else threadNotice('warn', text);
        } else if (turnId) turnNotice(turnId, 'error', text);
        else threadNotice('error', text);
        break;
      }
      case 'warning':
        threadNotice('warn', p.message as string);
        break;
      case 'turn/loopGuard':
        turnNotice(turnId, 'warn', loopGuardText(p.action as LoopGuardAction, p.detail as string));
        break;
      case 'thread/goal/judged': {
        const verdict = p.verdict as GoalVerdict;
        const reason = (p.reason as string | null | undefined) ?? undefined;
        turnNotice(turnId, verdict === 'notYet' ? 'info' : 'ok', goalVerdictText(verdict), { detail: reason, goalCheck: true });
        break;
      }
      case 'thread/goal/held':
        turnNotice(turnId, 'warn', goalHeldText(p.turns as number));
        break;
      case 'thread/promptSuggestion':
        suggestion = { turnId, text: p.suggestion as string };
        break;
      case 'thread/heldBack':
        heldBack = p.commands as HeldBackCommand[];
        break;
      case 'mcpServer/startupStatus/updated':
        mcp ??= { ...(state.mcp ?? {}) };
        mcp[p.name as string] = { status: p.status as McpServerStartupState, error: (p.error as string | null) ?? null };
        break;
      case 'turn/started':
      case 'turn/completed': {
        const turn = p.turn as Turn;
        const at = find(turn.id);
        if (at >= 0) edit()[at] = turnView(turn, (turns ?? state.turns)[at]);
        else edit().push(turnView(turn));
        break;
      }
      case 'item/started':
        changeItem(turnId, (p.item as Item).id, (before) => ({
          ...(p.item as Item),
          startedAtMs: p.startedAtMs as number,
          parentItemId: agentCall,
          liveOutput: before?.liveOutput,
        }));
        break;
      case 'item/completed':
        changeItem(turnId, (p.item as Item).id, (before) => ({
          ...(p.item as Item),
          startedAtMs: before?.startedAtMs,
          completedAtMs: p.completedAtMs as number,
          parentItemId: agentCall ?? before?.parentItemId ?? null,
        }));
        break;
      case 'item/agentMessage/delta':
      case 'item/reasoning/textDelta': {
        const type = message.method === 'item/agentMessage/delta' ? 'agentMessage' : 'reasoning';
        changeItem(turnId, p.itemId as string, (before) => {
          const text = (before && 'text' in before ? before.text : '') + (p.delta as string);
          return before ? ({ ...before, text } as ItemView) : ({ type, id: p.itemId as string, text } as ItemView);
        });
        break;
      }
      case 'item/toolCall/outputDelta':
        changeItem(turnId, p.itemId as string, (before) => {
          const output = ((before?.liveOutput ?? '') + (p.delta as string)).slice(-LIVE_OUTPUT_CHARS);
          return { ...(before as ItemView), liveOutput: output };
        });
        break;
      case 'item/toolCall/progress':
        changeItem(turnId, p.itemId as string, (before) => ({ ...(before as ItemView), progress: p.message } as ItemView));
        break;
    }
  }
  if (!turns && !notices && !mcp && !agentThreads && !suggestion && !heldBack) return state;
  return {
    ...state,
    turns: turns ?? state.turns,
    notices: notices ?? state.notices,
    mcp: mcp ?? state.mcp,
    agentThreads: agentThreads ?? state.agentThreads,
    suggestion: suggestion ?? state.suggestion,
    heldBack: heldBack ?? state.heldBack,
  };
}

/** The goal's latest check in `state`, with its reason, for the goal's indicator. */
export function lastGoalCheck(state: TranscriptState | null): Notice | null {
  for (const turn of [...(state?.turns ?? [])].reverse()) {
    const check = [...(turn.notices ?? [])].reverse().find((n) => n.goalCheck);
    if (check) return check;
  }
  return null;
}

const firstMessage = (turn: TurnView) => turn.items.find((item): item is Extract<ItemView, { type: 'userMessage' }> => item.type === 'userMessage');

/** A turn's prompt as it was typed: its text and skills, without a side chat's boundary. */
export function promptOf(turn: TurnView): string {
  const user = firstMessage(turn);
  return user ? userRow(user).text : '';
}

/** What of that prompt was dictated, for the box it goes back in. */
export const dictatedOf = (turn: TurnView): string[] => dictatedIn(firstMessage(turn)?.content ?? []);

/** The prompt that started a turn as you typed it: `/init`, not the prompt Koda sent for it. */
export function typedPrompt(turn: TurnView): string {
  const prompt = promptOf(turn);
  return prompt.trim() === INIT_PROMPT.trim() ? '/init' : prompt;
}

/** A prompt `/rewind` lists: the turn it started, and how many later turns go with it. */
export interface RewindChoice {
  turn: TurnView;
  prompt: string;
  after: number;
}

/**
 * The prompts `/rewind` lists, newest first, as the TUI's: each turn a
 * prompt of yours started. A turn the goal started (whose first message may
 * be text added while it ran), a review, and a prompt with nothing to show
 * aren't listed, though they go with an earlier one picked; nor are prompts
 * from before a compaction, whose summary replaced them.
 */
export function rewindChoices(turns: readonly TurnView[]): RewindChoice[] {
  const choices: RewindChoice[] = [];
  // A compaction replaced what came before it with a summary, so the turns
  // up to the one it ran in can't be rewound to.
  const compacted = turns.findLastIndex((turn) =>
    turn.items.some((item) => item.type === 'contextCompaction' && item.status === 'completed'),
  );
  turns.forEach((turn, i) => {
    if (i <= compacted) return;
    const first = turn.items[0];
    // A review starts with entering review mode.
    if (first?.type !== 'userMessage') return;
    const prompt = typedPrompt(turn);
    if (prompt.trim()) choices.push({ turn, prompt, after: turns.length - i - 1 });
  });
  return choices.reverse();
}

/**
 * The turn `/rewind N` takes out with every turn after it, as the TUI's:
 * the Nth from the end. An error in the TUI's words when N isn't 1 to 100
 * or the thread has fewer turns.
 */
export function rewindTarget(turns: readonly TurnView[], given: string): TurnView | string {
  const n = given.trim() === '' ? 1 : Number(given.trim());
  if (!Number.isInteger(n) || n < 1 || n > 100) {
    return 'Usage: /rewind [N]: pick a prompt to rewind to before, or take the last N turns (up to 100) out of the conversation.';
  }
  const target = turns[turns.length - n];
  if (!target) {
    return `This thread has ${turns.length} turn${turns.length === 1 ? '' : 's'}; nothing to rewind that far.`;
  }
  return target;
}

/** What a rewind says once it's done, in the TUI's words. */
export function rewoundText(turns: number): string {
  const what = turns === 1 ? 'the last turn' : `the last ${turns} turns`;
  return `Took ${what} out of the conversation. Files they changed are as they were.`;
}

/** The turn running now, if one is. */
export function runningTurn(state: TranscriptState): TurnView | undefined {
  const last = state.turns.at(-1);
  return last?.status === 'inProgress' ? last : undefined;
}

// ── Rows ─────────────────────────────────────────────────────────────────

type ToolCall = Extract<ItemView, { type: 'toolCall' }>;
type Lookup = 'read' | 'search' | 'list' | 'command';

/**
 * What a call looks up, as the TUI counts it; `null` if it isn't a lookup.
 * A command counts as what its `commandActions` say it does, whatever its
 * effect (since 0.8.0 the host rates no command read-only), as Codex's
 * `Explored` cell reads them; one with a part they can't read keeps its own
 * row. Other tools fold when the host says they only read.
 */
export function lookups(call: ToolCall): Lookup[] | null {
  const readOnly = call.effect === 'readOnly';
  if (call.tool === 'Bash') {
    const actions: CommandAction[] = call.commandActions ?? [];
    if (actions.length && !actions.some((a) => a.type === 'unknown')) {
      return actions.map((a) => (a.type === 'read' ? 'read' : a.type === 'listFiles' ? 'list' : 'search'));
    }
    // Stored when the host still rated commands: a read-only one is a command in the row.
    return readOnly ? ['command'] : null;
  }
  if (!readOnly) return null;
  switch (call.tool) {
    case 'Read':
      return ['read'];
    case 'Grep':
    case 'Glob':
      return ['search'];
    case 'List':
      return ['list'];
    default:
      return null;
  }
}

export interface Counts {
  read: number;
  search: number;
  list: number;
  command: number;
  /** Events read from the Mac's Calendar; null when it wasn't read. */
  event?: number | null;
  /** Emails read from its Mail; null when it wasn't looked at. */
  email?: number | null;
  /** Conversations read from its Messages; null when it wasn't read. */
  conversation?: number | null;
  /** Files edited or written. */
  edit?: number;
  /** Calls of any other tool. */
  tool?: number;
}

/** A file a row of tool work changed: its lines added and removed, and whether it is new. */
export interface FileEdit {
  path: string;
  added: number;
  removed: number;
  created: boolean;
}

/** The lines `diff` adds and removes: every line of a new file's, else the `+` and `-` lines. */
export function diffCounts(diff: string, created: boolean): { added: number; removed: number } {
  const lines = diff.split('\n');
  if (lines.at(-1) === '') lines.pop();
  if (created && !diff.startsWith('--- ') && !diff.startsWith('@@')) return { added: lines.length, removed: 0 };
  let added = 0;
  let removed = 0;
  for (const line of lines) {
    if (line.startsWith('+++') || line.startsWith('---')) continue;
    if (line.startsWith('+')) added++;
    else if (line.startsWith('-')) removed++;
  }
  return { added, removed };
}

/** The files `calls` changed, in the order first changed, each counted once over all its edits. */
export function editsOf(calls: readonly ToolCall[]): FileEdit[] {
  const byPath = new Map<string, FileEdit>();
  for (const call of calls) {
    if (call.status !== 'completed') continue;
    for (const change of call.changes ?? []) {
      const created = change.kind.type === 'add';
      const { added, removed } = diffCounts(change.diff, created);
      const before = byPath.get(change.path);
      byPath.set(
        change.path,
        before
          ? { ...before, added: before.added + added, removed: before.removed + removed }
          : { path: change.path, added, removed, created },
      );
    }
  }
  return [...byPath.values()];
}

/**
 * A row of tool work in Claude Code's words: `Read 3 files, ran 2 commands,
 * edited 1 file`; `Reading …` while one runs. One file changed is named,
 * as Claude's row names it: `ran 2 commands, created side-chat.ts`.
 */
export function lookupLabel(counts: Counts, running: boolean, edits: readonly FileEdit[] = []): string {
  const one = !running && edits.length === 1 && (counts.edit ?? 0) > 0 ? edits[0] : null;
  const parts = (
    [
      [counts.read, 'read', 'reading', 'file', 'files'],
      [counts.search, 'searched', 'searching', 'pattern', 'patterns'],
      [counts.list, 'listed', 'listing', 'directory', 'directories'],
      [counts.command, 'ran', 'running', 'command', 'commands'],
      [counts.edit ?? 0, 'edited', 'editing', 'file', 'files'],
      [counts.tool ?? 0, 'used', 'using', 'tool', 'tools'],
    ] as const
  )
    .filter(([n]) => n > 0)
    .map(([n, done, doing, single, many]) =>
      one && done === 'edited'
        ? `${one.created ? 'created' : 'edited'} ${one.path.split('/').pop()}`
        : `${running ? doing : done} ${n} ${n === 1 ? single : many}`,
    );
  const apps = macAppsLabel(counts, running);
  if (apps) parts.unshift(apps);
  const words = parts.join(', ');
  return (words.charAt(0).toUpperCase() + words.slice(1)) + (running ? '…' : '');
}

/** What a row of work read from the Mac's apps: `read 7 events, 4 emails and 2 conversations`. */
function macAppsLabel({ event, email, conversation }: Counts, running: boolean): string | null {
  const looked = [event, email, conversation].filter((n) => n != null);
  if (!looked.length) return null;
  const names = [
    [event, 'event', 'your calendar'],
    [email, 'email', 'your mail'],
    [conversation, 'conversation', 'your messages'],
  ] as const;
  const list = (all: string[]) => (all.length < 2 ? all.join('') : `${all.slice(0, -1).join(', ')} and ${all.at(-1)}`);
  // Nothing read yet, or nothing there: where it looked.
  if (!looked.some((n) => n > 0)) return `${running ? 'looking' : 'looked'} through ${list(names.flatMap(([n, , where]) => (n != null ? [where] : [])))}`;
  return `${running ? 'reading' : 'read'} ${list(names.flatMap(([n, one]) => (n ? [`${n} ${one}${n === 1 ? '' : 's'}`] : [])))}`;
}

/** A duration as Codex's TUI writes it: `<1s`, `12s`, `3m 4s`, `1h 2m 3s`. */
export function workedFor(ms: number): string {
  const secs = Math.floor(ms / 1000);
  const [h, m, s] = [Math.floor(secs / 3600), Math.floor((secs % 3600) / 60), secs % 60];
  if (h > 0) return `${h}h ${m}m ${s}s`;
  if (m > 0) return `${m}m ${s}s`;
  return s === 0 ? '<1s' : `${s}s`;
}

/** The tool that fills the next-step box (`koda-core/src/tools/wrap_up.rs`). */
export const WRAP_UP = 'WrapUp';

/** The next-step box: a recap, and the one question with its answers, the recommended one first. */
export interface NextStep {
  turnId: string;
  recap: string;
  ask: string;
  answers: string[];
}

const words = (value: unknown) => (typeof value === 'string' ? value.trim() : '');

/**
 * The box under the thread's last turn, as Claude Code's desktop app draws
 * it: from the turn's last `WrapUp` call, once the turn has completed, and
 * only when it asks something (a recap alone draws no box, as in Claude's).
 */
/** A plan Plan mode proposed: its text, in its reply's `<proposed_plan>` block, and its turn. */
export interface ProposedPlan {
  turnId: string;
  text: string;
}

const PROPOSED_PLAN = /<proposed_plan>\s*([\s\S]*?)\s*<\/proposed_plan>/;

/**
 * The latest plan the model proposed, as the TUI draws a `<proposed_plan>`
 * block (Codex's Plan mode): from a completed turn's last reply that has
 * one, while no later turn has followed it.
 */
export function proposedPlan(turns: readonly TurnView[]): ProposedPlan | null {
  const turn = turns.at(-1);
  if (!turn || turn.status !== 'completed') return null;
  for (const item of [...turn.items].reverse()) {
    if (item.type !== 'agentMessage' || item.parentItemId) continue;
    const found = PROPOSED_PLAN.exec(item.text);
    if (found?.[1].trim()) return { turnId: turn.id, text: found[1].trim() };
  }
  return null;
}

export function nextStep(turns: readonly TurnView[]): NextStep | null {
  const turn = turns.at(-1);
  if (!turn || turn.status !== 'completed') return null;
  const call = turn.items.findLast(
    (item): item is ToolCall => item.type === 'toolCall' && item.tool === WRAP_UP && !item.parentItemId && item.status === 'completed',
  );
  if (!call) return null;
  const recap = words(call.arguments.recap);
  const ask = words(call.arguments.ask);
  const answers = (Array.isArray(call.arguments.answers) ? call.arguments.answers : []).map(words).filter(Boolean).slice(0, 2);
  if (!ask || !answers.length) return null;
  return { turnId: turn.id, recap, ask, answers };
}

export type Row =
  | { kind: 'user'; key: string; text: string; attached: SentAttachment[] }
  | { kind: 'thought'; key: string; ms: number | null; text: string; running: boolean }
  | {
      kind: 'lookups';
      key: string;
      label: string;
      failed: number;
      /** Turned down by the user, or held back by the second model. */
      notRun: number;
      calls: ToolCall[];
      children: Record<string, ToolCall[]>;
      /** The files its edits changed, for the counts that open them in Changes. */
      edits: FileEdit[];
    }
  | { kind: 'tool'; key: string; call: ToolCall; children: ToolCall[] }
  | { kind: 'message'; key: string; text: string; streaming: boolean }
  | { kind: 'compaction'; key: string; text: string }
  /** The prompt of a scheduled job, which Koda sent by itself. */
  | { kind: 'scheduled'; key: string; name: string; text: string; jobId: string }
  /** Another thread's message, which Koda delivered. */
  | {
      kind: 'received';
      key: string;
      fromId: string;
      from: string;
      project: string | null;
      /** The user's words there. */
      request: string | null;
      text: string;
      files: readonly string[];
      sentAt: number;
    }
  /** Where a message to another thread went. */
  | { kind: 'sent'; key: string; sent: SentThreadMessage }
  /** What the model did to a scheduled job. */
  | { kind: 'job'; key: string; change: JobChange }
  /** A finished review, as Claude Code's Code review card: its text, and what was reviewed. */
  | { kind: 'review'; key: string; text: string; hint: string | null }
  | { kind: 'note'; key: string; text: string; tone: 'stopped' | Notice['tone'] };

/** Claude Code's desktop views, which Ctrl+O cycles. */
export type View = 'normal' | 'thinking' | 'verbose';

export const VIEWS: readonly View[] = ['normal', 'thinking', 'verbose'];

/** A file that went with a prompt, as the message shows it. */
export interface SentAttachment {
  name: string;
  kind: 'image' | 'file';
  /** An image's file on this computer, for its thumbnail. */
  path?: string;
}

/** Where the app saves a pasted image (`main/attachments.ts`). */
const PASTED = /(^|\/)koda-app-pasted\/pasted-[^/]+$/;

const baseName = (p: string) => p.split('/').pop() || p;

/**
 * A prompt as it was sent: its text (a skill as `$name`), and the files that
 * went with it. A file `@` mentioned is already in the text as `@path`, so
 * only the others are listed.
 */
/** A scheduled job's prompt, which nobody typed; null for any other. */
function scheduledRow(item: Extract<ItemView, { type: 'userMessage' }>): Extract<Row, { kind: 'scheduled' }> | null {
  const job = item.content.find((part) => part.type === 'scheduledJob');
  return job ? { kind: 'scheduled', key: item.id, name: job.name, text: job.text, jobId: job.jobId } : null;
}

/** Another thread's message; null for any other prompt. */
function receivedRow(item: Extract<ItemView, { type: 'userMessage' }>): Extract<Row, { kind: 'received' }> | null {
  const message = item.content.find((part) => part.type === 'threadMessage');
  if (!message) return null;
  return {
    kind: 'received',
    key: item.id,
    fromId: message.fromThreadId,
    from: message.fromThreadName,
    project: message.fromProjectName ?? null,
    request: message.request ?? null,
    text: message.text,
    files: message.files ?? [],
    sentAt: message.sentAt,
  };
}

function userRow(item: Extract<ItemView, { type: 'userMessage' }>): Extract<Row, { kind: 'user' }> {
  // A side chat's first question carries Codex's boundary: not what was typed.
  const text = withoutBoundary(
    item.content.reduce((said, part, i) => {
      if (part.type !== 'text' && part.type !== 'skill') return said;
      // The model gets a message's texts with a blank line between them,
      // whatever came with the first: several messages added to a turn can
      // reach it as one.
      const after = part.type === 'text' && item.content.slice(0, i).some((before) => before.type === 'text');
      const gap = !said ? '' : after ? '\n\n' : ' ';
      return said + gap + (part.type === 'text' ? part.text : `$${part.name}`);
    }, ''),
  );
  const attached: SentAttachment[] = [];
  for (const part of item.content) {
    if (part.type === 'mention') {
      const inText = [`@${part.name}`, `@"${part.name}"`, `@${part.path}`].some((token) => text.includes(token));
      if (!inText) attached.push({ name: part.name || baseName(part.path), kind: 'file' });
    } else if (part.type === 'localImage') {
      attached.push({ name: PASTED.test(part.path) ? 'Pasted image' : baseName(part.path), kind: 'image', path: part.path });
    } else if (part.type === 'image') {
      attached.push({ name: 'Image', kind: 'image' });
    }
  }
  return { kind: 'user', key: item.id, text, attached };
}

function itemMs(item: ItemView): number | null {
  return item.startedAtMs && item.completedAtMs ? item.completedAtMs - item.startedAtMs : null;
}

/**
 * Whether item `i` is the reply after a review, which says what the review's
 * card shows (Codex's `exit_review_mode` sends the review as the turn's
 * answer): the card stands for it, while it streams too.
 */
function repeatsReview(items: readonly ItemView[], i: number): boolean {
  const item = items[i];
  if (item.type !== 'agentMessage') return false;
  const exited = items.slice(0, i).findLast((before) => before.type === 'exitedReviewMode');
  return exited?.type === 'exitedReviewMode' && exited.review.trim().startsWith(item.text.trim());
}

/** The tools that read the Mac's own apps, and what each counts. */
const MAC_APP_TOOLS: Record<string, 'event' | 'email' | 'conversation' | undefined> = {
  ReadCalendar: 'event',
  SearchMail: 'email',
  ReadMail: 'email',
  ReadMessages: 'conversation',
};

/** The rows of one turn, in the view asked for. */
export function turnRows(turn: TurnView, view: View): Row[] {
  // A review's calls are the turn's own work (Codex forwards them flat):
  // shown as top-level calls, after the review's marker.
  const reviews = new Set(turn.items.filter((item) => item.type === 'enteredReviewMode').map((item) => item.id));
  const hint = turn.items.find((item) => item.type === 'enteredReviewMode');
  const reviewHint = hint?.type === 'enteredReviewMode' ? hint.review : null;
  const top = turn.items.filter(
    (item, i) => (!item.parentItemId || reviews.has(item.parentItemId)) && !repeatsReview(turn.items, i),
  );
  const children = (id: string) =>
    turn.items.filter((item): item is ToolCall => item.parentItemId === id && item.type === 'toolCall');
  const running = turn.status === 'inProgress';
  const rows: Row[] = [];
  // The turn's notices, each after the items that had come before it.
  const notices = (turn.notices ?? []).slice().sort((a, b) => a.afterItems - b.afterItems);
  let shown = 0;
  /** The notices that came before item `index` (all of them, at the end). */
  const noticesBefore = (index: number, close: () => void) => {
    while (shown < notices.length && notices[shown].afterItems <= index) {
      close();
      const n = notices[shown++];
      const text = view === 'verbose' && n.detail ? `${n.text} ${n.detail}` : n.text;
      rows.push({ kind: 'note', key: n.key, text, tone: n.tone });
    }
  };
  const indexOf = (item: ItemView) => turn.items.indexOf(item);

  if (view === 'verbose') {
    for (const item of top) {
      noticesBefore(indexOf(item), () => {});
      rows.push(...verboseRows(item, children, reviewHint));
    }
    noticesBefore(Number.POSITIVE_INFINITY, () => {});
  } else {
    // Normal and Thinking fold tool work, as Claude Code's desktop app does:
    // the calls between two things said become one row that says what was
    // done and opens to the calls. Verbose shows each call.
    let group: Extract<Row, { kind: 'lookups' }> | null = null;
    let counts: Required<Counts> = { read: 0, search: 0, list: 0, command: 0, event: null, email: null, conversation: null, edit: 0, tool: 0 };
    let groupRunning = false;
    const closeGroup = () => {
      if (group) {
        group.edits = editsOf(group.calls);
        // A command alone goes by what it does, in the model's words, as Claude Code's row does.
        const only = group.calls.length === 1 && group.calls[0].tool === 'Bash' ? commandName(group.calls[0]) : null;
        group.label = only ? `${only}${groupRunning ? '…' : ''}` : lookupLabel(counts, groupRunning, group.edits);
      }
      group = null;
    };
    for (const item of top) {
      // A notice splits a row of tool work, as the TUI breaks its run.
      noticesBefore(indexOf(item), closeGroup);
      if (item.type === 'reasoning') {
        // Thinking shows in the Thinking view only, where it came; in Normal
        // it's left out and doesn't split a row of tool work.
        if (view === 'thinking') {
          closeGroup();
          rows.push({ kind: 'thought', key: item.id, ms: itemMs(item), text: item.text, running: running && !item.completedAtMs });
        }
        continue;
      }
      // The next-step box is drawn under the turn, not as work done.
      if (item.type === 'toolCall' && item.tool === WRAP_UP) continue;
      // Nor is what was done to a scheduled job: its card says it.
      if (item.type === 'toolCall' && item.jobChange) continue;
      if (item.type === 'toolCall' && item.sentMessage) continue;
      if (item.type === 'toolCall') {
        if (!group) {
          // Its own key: its first call can be opened apart from it.
          group = { kind: 'lookups', key: `lookups-${item.id}`, label: '', failed: 0, notRun: 0, calls: [], children: {}, edits: [] };
          counts = { read: 0, search: 0, list: 0, command: 0, event: null, email: null, conversation: null, edit: 0, tool: 0 };
          groupRunning = false;
          rows.push(group);
        }
        const moved = movedAfter(item);
        if (moved !== null) {
          // Still running, in the background: a row of its own says so.
          if (group.calls.length) closeGroup();
          else rows.pop();
          group = null;
          const label = `${commandName(item) ?? 'A command'} · moved to the background after ${moved}`;
          rows.push({ kind: 'lookups', key: `lookups-${item.id}`, label, failed: 0, notRun: 0, calls: [item], children: {}, edits: [] });
          continue;
        }
        const g = group as Extract<Row, { kind: 'lookups' }>;
        g.calls.push(item);
        const kids = children(item.id);
        if (kids.length) g.children[item.id] = kids;
        const looked = lookups(item);
        const kind = MAC_APP_TOOLS[item.tool];
        if (kind && (item.macAppReading || item.status === 'inProgress')) counts[kind] = (counts[kind] ?? 0) + (item.macAppReading?.count ?? 0);
        else if (looked) for (const l of looked) counts[l]++;
        else if (item.tool === 'Bash') counts.command++;
        else if (item.tool === 'Edit' || item.tool === 'Write') counts.edit++;
        else counts.tool++;
        if (item.status === 'inProgress') groupRunning = true;
        if (item.status === 'failed') g.failed++;
        if (item.status === 'declined') g.notRun++;
        continue;
      }
      closeGroup();
      if (item.type === 'userMessage') rows.push(scheduledRow(item) ?? receivedRow(item) ?? userRow(item));
      else if (item.type === 'agentMessage') {
        rows.push({ kind: 'message', key: item.id, text: item.text, streaming: running && !item.completedAtMs });
      } else if (item.type === 'contextCompaction') {
        if (!saidByTurnError(item)) rows.push({ kind: 'compaction', key: item.id, text: compactionText(item) });
      } else if (item.type === 'enteredReviewMode') {
        rows.push({ kind: 'compaction', key: item.id, text: `Code review: ${item.review}` });
      } else if (item.type === 'exitedReviewMode') {
        rows.push({ kind: 'review', key: item.id, text: item.review, hint: reviewHint });
      }
    }
    closeGroup();
    noticesBefore(Number.POSITIVE_INFINITY, closeGroup);
  }
  // Under what the model says of them, as the next-step box is.
  for (const item of top) {
    if (item.type === 'toolCall' && item.jobChange) rows.push({ kind: 'job', key: `job-${item.id}`, change: item.jobChange });
    if (item.type === 'toolCall' && item.sentMessage) rows.push({ kind: 'sent', key: `sent-${item.id}`, sent: item.sentMessage });
  }

  if (turn.status === 'interrupted') rows.push({ kind: 'note', key: `${turn.id}-end`, text: 'Stopped', tone: 'stopped' });
  if (turn.status === 'failed') {
    const text = turn.error ?? 'The turn failed';
    // Said already, by the error that ended it.
    if (!notices.some((n) => n.tone === 'error' && n.text === text)) {
      rows.push({ kind: 'note', key: `${turn.id}-end`, text, tone: 'error' });
    }
  }
  return rows;
}

/** A failed compaction whose turn fails with it, `/compact`'s or one after a context overflow: the turn's error says why, so it has no line of its own, as in the TUI. */
function saidByTurnError(item: Extract<ItemView, { type: 'contextCompaction' }>): boolean {
  return (item.trigger === 'manual' || item.trigger === 'overflow') && item.status === 'failed';
}

/** Why a compaction was skipped, by the protocol's code, in the TUI's words. */
const SKIP_REASONS: Partial<Record<string, string>> = {
  pending_tool_calls: 'tool calls are still pending.',
  too_short: 'there is too little to summarize yet.',
  history_too_large: 'the history is too large for this model to summarize. Switch to a model with a larger context window, or start a new thread.',
};

/** What a compaction's line says; one that changed nothing says why, and one with no summary says so, in the TUI's words. */
function compactionText(item: Extract<ItemView, { type: 'contextCompaction' }>): string {
  const reason = item.reason ?? 'no reason given';
  if (item.status === 'failed') return `Compact failed: ${reason}`;
  if (item.status === 'skipped') return `Not compacting: ${SKIP_REASONS[reason] ?? reason}`;
  if (item.status === 'inProgress') return 'Compacting the conversation…';
  if (item.summaryTokens == null) return `Dropped ${item.messagesRemoved ?? 0} older messages without a summary`;
  if (item.messagesUncovered) return `Context compacted. The oldest ${item.messagesUncovered} messages didn’t fit: the summary was written without them`;
  return 'Context compacted';
}

function verboseRows(item: ItemView, children: (id: string) => ToolCall[], reviewHint: string | null): Row[] {
  switch (item.type) {
    case 'userMessage':
      return [scheduledRow(item) ?? receivedRow(item) ?? userRow(item)];
    case 'reasoning':
      return [{ kind: 'thought', key: item.id, ms: itemMs(item), text: item.text, running: !item.completedAtMs }];
    case 'agentMessage':
      return [{ kind: 'message', key: item.id, text: item.text, streaming: !item.completedAtMs }];
    case 'toolCall':
      return [{ kind: 'tool', key: item.id, call: item, children: children(item.id) }];
    case 'contextCompaction':
      return saidByTurnError(item) ? [] : [{ kind: 'compaction', key: item.id, text: compactionText(item) }];
    case 'enteredReviewMode':
      return [{ kind: 'compaction', key: item.id, text: `Code review: ${item.review}` }];
    case 'exitedReviewMode':
      return [{ kind: 'review', key: item.id, text: item.review, hint: reviewHint }];
  }
}

// ── Tool output ──────────────────────────────────────────────────────────

/** Terminal escape sequences, which a command's output may carry; the window shows text. */
// eslint-disable-next-line no-control-regex
const ESCAPES = /\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]/g;

export function plain(text: string): string {
  return text.replace(ESCAPES, '');
}

export interface OutputLine {
  text: string;
  stderr: boolean;
}

/** What the shell tool says first of a command that reached its time limit (`moved_message` in `shell.rs`). */
const MOVED = /^Command did not complete within its (\d+)s timeout\b.* was moved to the background/;

/** How long a command ran before it was moved to the background; null when it wasn't. */
export function movedAfter(call: ToolCall): string | null {
  const moved = call.tool === 'Bash' && call.status === 'completed' ? MOVED.exec(call.output ?? '') : null;
  if (!moved) return null;
  const secs = Number(moved[1]);
  return secs % 60 ? workedFor(secs * 1000) : `${secs / 60}m`;
}

/**
 * What a command printed, from the result Koda's shell tool writes for the
 * model (`Exit code: 0 | stdout: 9 lines | …`, a `--- stdout (9 lines) ---`
 * header over each stream), as koda-tui's `command_output` reads it. `null`
 * for any other text.
 */
export function commandOutput(output: string): { code: number | null; lines: OutputLine[] } | null {
  // One that went on in the background has no code yet, and what comes before
  // its output is said to the model.
  if (MOVED.test(output)) {
    const printed = output.search(/^--- (stdout|stderr)/m);
    return { code: null, lines: printed < 0 ? [] : printedLines(output.slice(printed).split('\n')) };
  }
  const rows = output.split('\n');
  const first = rows[0]?.startsWith('Exit code: ') ? rows[0].slice('Exit code: '.length) : null;
  if (first === null) return null;
  const code = Number.parseInt(first.split(' |')[0].trim(), 10);
  if (Number.isNaN(code)) return null;
  return { code, lines: printedLines(rows.slice(1)) };
}

/** The lines a command printed, without the headers and notes the shell tool puts between them. */
function printedLines(rows: string[]): OutputLine[] {
  const lines: OutputLine[] = [];
  let stderr = false;
  for (const row of rows) {
    const header = /^--- (stdout|stderr)(?: \(.*\))? ---$/.exec(row);
    if (header) {
      stderr = header[1] === 'stderr';
      while (lines.length && lines.at(-1)!.text === '') lines.pop();
      continue;
    }
    if (
      row.startsWith('Warning: truncated output') ||
      row.startsWith('Total output lines: ') ||
      row.startsWith('To see what is missing, narrow the command')
    ) {
      continue;
    }
    if (row === '' && lines.length === 0) continue;
    lines.push({ text: row, stderr });
  }
  while (lines.length && lines.at(-1)!.text === '') lines.pop();
  return lines;
}

/** Lines shown folded: the first and, when the call failed, the last. */
export const FOLD_HEAD = 5;
export const FOLD_TAIL = 5;

/** A tool's output as the window shows it, and how many lines folding hides. */
export function shownOutput(call: ToolCall, full: boolean): { lines: OutputLine[]; hidden: number; exitCode: number | null } {
  const raw = plain(call.output ?? call.liveOutput ?? '');
  const parsed = call.tool === 'Bash' ? commandOutput(raw) : null;
  let lines: OutputLine[] = parsed
    ? parsed.lines
    : raw
        .split('\n')
        .filter((_, i, all) => !(i === all.length - 1 && all[i] === ''))
        .map((text) => ({ text, stderr: false }));
  const exitCode = parsed ? parsed.code : (call.exitCode ?? null);
  // A read's content is hidden until asked for: its line count, as the TUI's `└ 123 lines`.
  if (call.tool === 'Read' && !full) return { lines: [], hidden: lines.length, exitCode };
  if (full) return { lines, hidden: 0, exitCode };
  const failed = call.status === 'failed';
  const keep = FOLD_HEAD + (failed ? FOLD_TAIL : 0);
  if (lines.length <= keep) return { lines, hidden: 0, exitCode };
  const hidden = lines.length - keep;
  lines = failed ? [...lines.slice(0, FOLD_HEAD), ...lines.slice(-FOLD_TAIL)] : lines.slice(0, FOLD_HEAD);
  return { lines, hidden, exitCode };
}

/** What a command does, in the model's words, on one line; null when it didn't say. */
export function commandName(call: ToolCall): string | null {
  const said = (call.arguments as { description?: unknown } | null)?.description;
  return (typeof said === 'string' && said.trim().replace(/\s+/g, ' ')) || null;
}

/** The item a running turn is on. */
function liveItem(turn: TurnView): ItemView | undefined {
  // A review's calls are the turn's own work (Codex forwards them flat):
  // shown as top-level calls, after the review's marker.
  const reviews = new Set(turn.items.filter((item) => item.type === 'enteredReviewMode').map((item) => item.id));
  const top = turn.items.filter((item) => !item.parentItemId || reviews.has(item.parentItemId));
  return [...top].reverse().find((item) => !item.completedAtMs && item.type !== 'userMessage');
}

/** When the command a running turn is on started, if it is on one. */
export function commandStartedAt(turn: TurnView): number | null {
  const live = liveItem(turn);
  return (live?.type === 'toolCall' && live.tool === 'Bash' && live.startedAtMs) || null;
}

/** What a running turn is on, in the TUI's status-line words; a command by its name. */
export function statusLine(turn: TurnView): string {
  const live = liveItem(turn);
  if (!live) return 'Working…';
  if (live.type === 'reasoning') return 'Thinking…';
  if (live.type === 'agentMessage') return 'Writing…';
  if (live.type === 'contextCompaction') return 'Compacting the conversation…';
  if (live.type !== 'toolCall') return 'Working…';
  const action = live.commandActions?.[0];
  const args = (live.arguments ?? {}) as Record<string, unknown>;
  const base = (p: unknown) => (typeof p === 'string' ? p.split('/').pop() : undefined);
  if (action?.type === 'read') return `Reading ${action.name}`;
  if (action?.type === 'search' && action.query) return `Searching for "${action.query}"`;
  if (action?.type === 'listFiles') return `Listing ${action.path ?? 'files'}`;
  if (live.tool === 'Read' && base(args.file_path)) return `Reading ${base(args.file_path)}`;
  if ((live.tool === 'Edit' || live.tool === 'Write') && base(args.file_path)) return `Editing ${base(args.file_path)}`;
  if (live.tool === 'InvokeAgent' && typeof args.agent_name === 'string') return `Waiting on ${args.agent_name}`;
  if (live.tool === 'Bash') return commandName(live) ?? 'Running a command';
  if (live.tool === WRAP_UP) return 'Wrapping up';
  if (live.tool === 'ReadCalendar') return 'Reading your calendar';
  if (live.tool === 'ReadMessages') return 'Reading your messages';
  if (MAC_APP_TOOLS[live.tool]) return 'Reading your mail';
  return `Running ${live.tool}`;
}
