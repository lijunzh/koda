// What `/` and `$` offer in the prompt box, as Claude Code's desktop app
// offers them: `/` opens a menu of your skills and the app's commands, and
// a command typed at the start of a prompt runs in the app instead of going
// to the model. Codex keeps its commands in the client too (its protocol has
// no list of them), so the table is here, each command doing what the TUI's
// does through the same server methods. `$` lists the skills alone, as in
// Codex and Koda's TUI; a skill goes as `$name`, which the server reads.
import type { SkillMetadata, UserInput } from '../protocol/types.gen';

/**
 * Where a command works: in the app, only in Koda's terminal interface
 * (it is about the terminal), or not in the app yet.
 */
export type Where = 'app' | 'terminal' | 'later';

export interface Command {
  name: string;
  /** Other names that run it. */
  aliases?: readonly string[];
  description: string;
  /** What may follow the name, shown greyed after it. */
  argumentHint?: string;
  where: Where;
}

/** The TUI's commands, in its order, with where each works. */
export const COMMANDS: readonly Command[] = [
  { name: 'agents', description: 'List the sub-agents Koda can invoke', where: 'later' },
  { name: 'archive', description: 'Archive this session', where: 'app' },
  { name: 'btw', description: 'Ask a quick question in a side chat', argumentHint: '[question]', where: 'app' },
  { name: 'compact', description: 'Summarize the conversation to free context', where: 'app' },
  { name: 'context', description: 'Show what fills the context window', where: 'app' },
  { name: 'copy', description: "Copy Koda's last reply", where: 'app' },
  { name: 'diff', description: 'Show the changes, in Changes', where: 'app' },
  { name: 'exit', aliases: ['quit'], description: 'Quit the session', where: 'terminal' },
  { name: 'expand', description: 'Show full output of last tool call', where: 'terminal' },
  { name: 'feedback', description: 'Send feedback with logs', where: 'later' },
  { name: 'focus', description: 'Focus on one part of the screen', where: 'terminal' },
  { name: 'fork', description: 'Fork this session into a new one', where: 'app' },
  {
    name: 'goal',
    description: 'Set, pause, resume or clear the goal',
    argumentHint: '[objective | pause | resume | clear]',
    where: 'app',
  },
  { name: 'help', description: 'Show the commands', where: 'app' },
  { name: 'init', description: 'Write an AGENTS.md for this project', where: 'later' },
  { name: 'key', aliases: ['keys'], description: 'Manage API keys, in Settings', where: 'app' },
  { name: 'mcp', description: 'Show the MCP servers', where: 'app' },
  { name: 'memory', description: 'View or save project and global memory', where: 'later' },
  { name: 'model', description: 'Pick a model and its effort', where: 'app' },
  { name: 'new', aliases: ['clear'], description: 'Start a new session', where: 'app' },
  { name: 'plan', description: 'Switch to Plan mode, and ask', argumentHint: '[prompt]', where: 'app' },
  { name: 'provider', description: "Pick another provider's model", where: 'app' },
  { name: 'rename', description: 'Rename this session', argumentHint: '[name]', where: 'app' },
  { name: 'resume', aliases: ['sessions'], description: 'Open an earlier session', where: 'later' },
  { name: 'review', description: 'Review the changes in a separate session', where: 'later' },
  { name: 'rewind', description: 'Take the last turns out of the conversation', where: 'later' },
  { name: 'side', description: 'Ask a quick question in a side chat', argumentHint: '[question]', where: 'app' },
  { name: 'skills', description: 'List the skills', where: 'app' },
  { name: 'status', description: 'Show the session, model, mode and context', where: 'app' },
  { name: 'stop', aliases: ['clean'], description: 'Stop all background commands', where: 'app' },
  { name: 'verbose', description: 'Every step in full, or folded', where: 'app' },
  { name: 'vim', description: 'Toggle vim-mode editing in the input', where: 'terminal' },
];

/** The commands the `/` menu shows first, as Claude's shows Model, Mode and Compact. */
export const FEATURED = ['model', 'plan', 'compact'];

/** A skill a person may pick, as `skills/list` gives it. */
export interface Skill {
  name: string;
  description: string;
  /** Its `SKILL.md`; none for a skill built into Koda. */
  path: string | null;
}

/** The skills of `skills/list` a person may pick. */
export function pickable(skills: readonly SkillMetadata[]): Skill[] {
  const seen = new Set<string>();
  return skills
    .filter((s) => s.userInvocable && s.enabled && !seen.has(s.name) && seen.add(s.name))
    .map((s) => ({ name: s.name, description: s.description, path: s.path ?? null }))
    .sort((a, b) => a.name.localeCompare(b.name));
}

/** What the cursor is typing: a `/` or `$` word, where it starts and what follows the sign. */
export interface Typed {
  sign: '/' | '$';
  start: number;
  query: string;
  /** The word starts the prompt: only then is a command run. */
  atStart: boolean;
}

/**
 * The `/` or `$` word the cursor is at the end of, if any. A word starts the
 * prompt or follows a space, as in Claude's app; a second `/` (a path) or
 * anything but a name's characters closes it, as does the space after it.
 */
export function typedWord(text: string, cursor: number): Typed | null {
  let start = cursor;
  while (start > 0 && !/\s/.test(text[start - 1])) start -= 1;
  const word = text.slice(start, cursor);
  const sign = word[0];
  if (sign !== '/' && sign !== '$') return null;
  const query = word.slice(1);
  if (!/^[\w:.-]*$/.test(query)) return null;
  return { sign, start, query, atStart: text.slice(0, start).trim() === '' };
}

/**
 * How well `query` matches a name, its aliases and description, best first,
 * as Claude's menu ranks: the exact name, an exact alias, a name starting
 * with it, an alias starting with it, a name containing it, then its
 * description's words. `null` when it doesn't match.
 */
export function rank(query: string, name: string, aliases: readonly string[] = [], description = ''): number | null {
  const q = query.toLowerCase();
  if (!q) return 0;
  const n = name.toLowerCase();
  const as = aliases.map((a) => a.toLowerCase());
  if (n === q) return 0;
  if (as.includes(q)) return 1;
  if (n.startsWith(q)) return 2;
  if (as.some((a) => a.startsWith(q))) return 3;
  if (n.includes(q)) return 4;
  // Claude searches the first 20 words of the description.
  const words = description.toLowerCase().split(/\s+/).slice(0, 20);
  if (words.some((w) => w.startsWith(q))) return 5;
  return null;
}

/** The order of a list: by rank, then by `used` (most first), then as given. */
function ranked<T>(items: readonly T[], score: (item: T) => number | null, used: (item: T) => number = () => 0): T[] {
  return items
    .map((item, i) => ({ item, i, r: score(item) }))
    .filter((x): x is { item: T; i: number; r: number } => x.r !== null)
    .sort((a, b) => a.r - b.r || used(b.item) - used(a.item) || a.i - b.i)
    .map((x) => x.item);
}

export type MenuItem =
  | { kind: 'skill'; skill: Skill }
  | { kind: 'command'; command: Command }
  | { kind: 'more'; section: 'skills' | 'commands'; label: string };

export interface MenuSection {
  title: string;
  items: MenuItem[];
}

/** What the menu shows in full: everything, or all of one section. */
export type MenuView = 'top' | 'skills' | 'commands';

/** How many of a section the menu shows before "All skills ›" or "More commands ›". */
const SHOWN = { top: 3, typed: 4 };

/**
 * The menu for `typed`: Claude's sections, Skills then Commands. Empty, it
 * shows three skills (the most used first), then Model, Mode and Compact,
 * then a row for all of each; typed, up to four of each that match, then a
 * row for the rest. `$`, or `/` after other text, lists only skills.
 */
export function menuFor(
  typed: Typed,
  view: MenuView,
  skills: readonly Skill[],
  commands: readonly Command[],
  used: (skill: string) => number = () => 0,
): MenuSection[] {
  const skillItems = ranked(skills, (s) => rank(typed.query, s.name, [], s.description), (s) => used(s.name)).map(
    (skill): MenuItem => ({ kind: 'skill', skill }),
  );
  const offered = commands.filter((c) => c.where === 'app');
  const commandItems = ranked(offered, (c) => rank(typed.query, c.name, c.aliases, c.description)).map(
    (command): MenuItem => ({ kind: 'command', command }),
  );
  const sections: MenuSection[] = [];
  const withCommands = typed.sign === '/' && typed.atStart && offered.length > 0;
  if (typed.sign === '$' || !withCommands || view === 'skills') {
    if (skillItems.length) sections.push({ title: 'Skills', items: skillItems });
    return sections;
  }
  if (view === 'commands') return commandItems.length ? [{ title: 'Commands', items: commandItems }] : [];
  const cap = typed.query ? SHOWN.typed : SHOWN.top;
  if (skillItems.length) {
    const shown = skillItems.slice(0, cap);
    if (skillItems.length > cap) {
      const rest = skillItems.length - cap;
      shown.push({ kind: 'more', section: 'skills', label: typed.query ? `${rest} more ${rest === 1 ? 'skill' : 'skills'}` : 'All skills' });
    }
    sections.push({ title: 'Skills', items: shown });
  }
  const top = typed.query
    ? commandItems.slice(0, cap)
    : FEATURED.flatMap((name) => commandItems.filter((i) => i.kind === 'command' && i.command.name === name));
  if (top.length) {
    const rest = commandItems.length - top.length;
    const shown = [...top];
    if (rest > 0) shown.push({ kind: 'more', section: 'commands', label: typed.query ? `${rest} more ${rest === 1 ? 'command' : 'commands'}` : 'All commands' });
    sections.push({ title: 'Commands', items: shown });
  }
  return sections;
}

/** A prompt that is a command: `/name` and what follows it. */
export function commandOf(prompt: string, commands: readonly Command[]): { command: Command; args: string } | null {
  const match = /^\/([\w-]+)(?:\s+([\s\S]*))?$/.exec(prompt.trim());
  if (!match) return null;
  const name = match[1].toLowerCase();
  const command = commands.find((c) => c.name === name || c.aliases?.includes(name));
  return command ? { command, args: (match[2] ?? '').trim() } : null;
}

/** Why a command doesn't run here, in Claude's words for its own. */
export function notHere(command: Command): string | null {
  if (command.where === 'terminal') return `/${command.name} only works in Koda in a terminal.`;
  if (command.where === 'later') return `/${command.name} isn't available in the app yet. It works in Koda in a terminal.`;
  return null;
}

/** `text` with the word from `start` to `cursor` replaced by `inserted` and a space. */
export function replaceWord(text: string, start: number, cursor: number, inserted: string): { text: string; cursor: number } {
  const after = text.slice(cursor).replace(/^\S*/, '').replace(/^ /, '');
  const word = `${inserted} `;
  return { text: text.slice(0, start) + word + after, cursor: start + word.length };
}

/**
 * A `skill` part for each skill the text names as `$name`, as Codex's client
 * sends a picked skill beside the text. The server also reads `$name` from
 * the text itself, so a skill typed in full loads the same way.
 */
export function skillParts(text: string, skills: readonly Skill[]): UserInput[] {
  const named = new Set(Array.from(text.matchAll(/(?:^|[^\w$])\$([\w:.-]+)/g), (m) => m[1].replace(/[.:]+$/, '')));
  return skills.filter((s) => named.has(s.name)).map((s) => ({ type: 'skill', name: s.name, path: s.path ?? '' }));
}
