// What `/` and `$` offer in the prompt box, as Claude Code's desktop app
// offers them: `/` opens a menu of your skills and the app's commands, and
// a command typed at the start of a prompt runs in the app instead of going
// to the model. The commands are the TUI's, from the one table both clients
// read (koda-protocol/src/slash_commands.json), as Claude Code's terminal and
// desktop app run one set: a command means the same in both, and one the app
// can't run says so. `$` lists the skills alone, as in Codex and Koda's TUI;
// a skill goes as `$name`, which the server reads.
import { SLASH_COMMANDS } from '../protocol/commands.gen';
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

/** Where the table says each command runs, in the app's terms. */
const WHERE = { yes: 'app', no: 'terminal', later: 'later' } as const;

/** Every command, in the table's order, with where each works. */
export const COMMANDS: readonly Command[] = SLASH_COMMANDS.map((c) => ({
  name: c.name,
  aliases: c.aliases,
  description: c.description,
  argumentHint: c.argumentHint,
  where: WHERE[c.app],
}));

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

/** Whether `command` is the one `query` names in full. */
export function isNamed(command: Command, query: string): boolean {
  const q = query.toLowerCase();
  return command.name === q || Boolean(command.aliases?.includes(q));
}

/**
 * The menu for `typed`: Claude's sections, Skills then Commands. A command
 * typed in full, unless a skill has that name, puts Commands first; one that
 * doesn't run here shows no menu, so that Enter sends it and the box says why,
 * instead of picking a skill that only resembles it. Empty, it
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
  const inFull = COMMANDS.find((c) => isNamed(c, typed.query)) && !skills.some((s) => s.name.toLowerCase() === typed.query.toLowerCase());
  if (inFull && !offered.some((c) => isNamed(c, typed.query))) return [];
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
    sections[inFull ? 'unshift' : 'push']({ title: 'Commands', items: shown });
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

/** A token count as `/goal budget` takes it, as the TUI reads it: `200000`, `200k`, `1.5m`. */
export function parseTokens(text: string): number | null {
  const t = text.trim().toLowerCase().replace(/[,_]/g, '');
  const scale = t.endsWith('k') ? 1_000 : t.endsWith('m') ? 1_000_000 : 1;
  const number = Number(scale === 1 ? t : t.slice(0, -1));
  if (!t || !Number.isFinite(number)) return null;
  const tokens = Math.round(number * scale);
  return tokens >= 1 && Number.isSafeInteger(tokens) ? tokens : null;
}

/** The event that opens a session's goal details, as `/goal` alone shows them. */
export const SHOW_GOAL = 'koda:show-goal';

/** Why a command doesn't run here, in Claude's words for its own. */
export function notHere(command: Command): string | null {
  if (command.where === 'terminal') return `/${command.name} only works in Koda in a terminal.`;
  if (command.where === 'later') return `/${command.name} isn't available in the app yet. It works in Koda in a terminal.`;
  return null;
}

/** Whether what follows `command` would be lost: it takes nothing. (The table's hint is missing for `/model <name>` and `/diff commit`.) */
export function takesNothing(command: Command): boolean {
  return !command.argumentHint && command.name !== 'model' && command.name !== 'diff';
}

/**
 * Whether a command is for after the running turn: it starts one of its own, or
 * puts the session away. Codex and Claude Code queue these; others, such as
 * `/status` and `/model`, run at any time.
 */
export function waitsForTurn({ command, args }: { command: Command; args: string }): boolean {
  if (command.name === 'plan') return args !== '';
  if (command.name === 'diff') return args === 'commit';
  return ['archive', 'compact', 'init', 'review'].includes(command.name);
}

/** The commands that work before a session has started, on the New session page. */
const WITHOUT_SESSION: readonly string[] = ['help', 'key', 'model', 'new', 'plan', 'provider', 'resume', 'skills'];
export const START_COMMANDS: readonly Command[] = COMMANDS.filter((c) => WITHOUT_SESSION.includes(c.name));

/** Why a command doesn't run before the session has started. */
export function notYet(command: Command): string | null {
  const never = notHere(command);
  if (never || START_COMMANDS.includes(command)) return never;
  return `/${command.name} works once the session has started. Send a first message to start it.`;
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
