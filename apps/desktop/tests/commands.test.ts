// The `/` and `$` menu's list (`renderer/commands.ts`): what a word opens,
// how it ranks, the sections Claude's menu shows, and a typed command.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  COMMANDS,
  commandOf,
  menuFor,
  type MenuItem,
  notHere,
  notYet,
  parseTokens,
  pickable,
  rank,
  replaceWord,
  type Skill,
  START_COMMANDS,
  takesNothing,
  skillParts,
  typedWord,
  waitsForTurn,
} from '../src/renderer/commands';

const skill = (name: string, description = `${name} things`): Skill => ({ name, description, path: `/s/${name}/SKILL.md` });
const SKILLS = ['commit', 'deploy', 'docs', 'pdf', 'review-pr'].map((n) => skill(n));
const names = (items: MenuItem[]) =>
  items.map((i) => (i.kind === 'skill' ? `$${i.skill.name}` : i.kind === 'command' ? `/${i.command.name}` : `> ${i.label}`));

describe('typedWord', () => {
  it('opens on / or $ at the start or after a space', () => {
    expect(typedWord('/com', 4)).toEqual({ sign: '/', start: 0, query: 'com', atStart: true });
    expect(typedWord('fix it /co', 10)).toEqual({ sign: '/', start: 7, query: 'co', atStart: false });
    expect(typedWord('  $pd', 5)).toEqual({ sign: '$', start: 2, query: 'pd', atStart: true });
    expect(typedWord('/', 1)?.query).toBe('');
  });

  it('closes on a path, a space or other characters', () => {
    expect(typedWord('/usr/bin', 8)).toBeNull();
    expect(typedWord('/compact ', 9)).toBeNull();
    expect(typedWord('a/b', 3)).toBeNull();
    expect(typedWord('$(pwd)', 6)).toBeNull();
  });
});

describe('rank', () => {
  it('ranks as Claude: exact, alias, prefix, alias prefix, substring, description', () => {
    expect(rank('new', 'new', ['clear'])).toBe(0);
    expect(rank('clear', 'new', ['clear'])).toBe(1);
    expect(rank('ne', 'new')).toBe(2);
    expect(rank('cle', 'new', ['clear'])).toBe(3);
    expect(rank('act', 'compact')).toBe(4);
    expect(rank('summ', 'compact', [], 'Summarize the conversation')).toBe(5);
    expect(rank('zzz', 'compact')).toBeNull();
  });
});

describe('menuFor', () => {
  const slash = (query: string, atStart = true) => ({ sign: '/' as const, start: 0, query, atStart });

  it('empty: three skills, the most used first, then Model, Mode and Compact', () => {
    const used = (n: string) => (n === 'pdf' ? 5 : 0);
    const sections = menuFor(slash(''), 'top', SKILLS, COMMANDS, used);
    expect(sections.map((s) => s.title)).toEqual(['Skills', 'Commands']);
    expect(names(sections[0].items)).toEqual(['$pdf', '$commit', '$deploy', '> All skills']);
    expect(names(sections[1].items)).toEqual(['/model', '/plan', '/compact', '> All commands']);
  });

  it('typed: up to four of each, then a row for the rest', () => {
    const sections = menuFor(slash('d'), 'top', SKILLS, COMMANDS);
    // Prefixes before a name that only contains it.
    expect(names(sections[0].items)).toEqual(['$deploy', '$docs', '$pdf']);
    expect(names(sections[1].items)[0]).toBe('/diff');
    const many = ['xa', 'xb', 'xc', 'xd', 'xe', 'xf'].map((n) => skill(n));
    expect(names(menuFor(slash('x'), 'top', many, COMMANDS)[0].items)).toEqual(['$xa', '$xb', '$xc', '$xd', '> 2 more skills']);
  });

  it('puts the commands first when one is typed in full, unless a skill has its name', () => {
    const titles = (query: string, skills = SKILLS) => menuFor(slash(query), 'top', skills, COMMANDS).map((s) => s.title);
    const about = [skill('model-picker'), skill('clearing')];
    expect(titles('mode', about)).toEqual(['Skills', 'Commands']);
    expect(titles('model', about)).toEqual(['Commands', 'Skills']);
    expect(names(menuFor(slash('model'), 'top', about, COMMANDS)[0].items)[0]).toBe('/model');
    expect(titles('clear', about)).toEqual(['Commands', 'Skills']);
    expect(titles('model', [skill('model')])).toEqual(['Skills', 'Commands']);
  });

  it("shows no menu for a command typed in full that doesn't run here", () => {
    const similar = [skill('code-review'), skill('vim-tips')];
    const titles = (query: string, commands = COMMANDS) => menuFor(slash(query), 'top', similar, commands).map((s) => s.title);
    expect(titles('vim')).toEqual([]);
    expect(titles('review', START_COMMANDS)).toEqual([]);
    expect(titles('revie', START_COMMANDS)).toEqual(['Skills']);
    // A box without commands lists its skills as ever.
    expect(titles('review', [])).toEqual(['Skills']);
  });

  it('offers only what runs in the app', () => {
    const all = menuFor(slash(''), 'commands', SKILLS, COMMANDS)[0].items;
    expect(names(all)).toContain('/compact');
    expect(names(all)).not.toContain('/vim');
    expect(names(all)).not.toContain('/feedback');
    // Brought to the app with 0.9.0's command gaps.
    expect(names(all)).toEqual(expect.arrayContaining(['/agents', '/resume']));
  });

  it('$, or / after other text, lists only skills', () => {
    expect(menuFor({ sign: '$', start: 0, query: 'd', atStart: true }, 'top', SKILLS, COMMANDS).map((s) => s.title)).toEqual(['Skills']);
    expect(menuFor(slash('', false), 'top', SKILLS, COMMANDS).map((s) => s.title)).toEqual(['Skills']);
  });

  it('a "more" row shows its whole section', () => {
    expect(names(menuFor(slash(''), 'skills', SKILLS, COMMANDS)[0].items)).toHaveLength(5);
  });
});

describe('commandOf', () => {
  it('finds a command and what follows it, by name or alias', () => {
    expect(commandOf('/rename  Release notes ', COMMANDS)).toMatchObject({ command: { name: 'rename' }, args: 'Release notes' });
    expect(commandOf('/clear', COMMANDS)?.command.name).toBe('new');
    expect(commandOf('/btw why?', COMMANDS)).toMatchObject({ command: { name: 'side' }, args: 'why?' });
  });

  it('leaves other text alone', () => {
    expect(commandOf('/usr/bin is on the path', COMMANDS)).toBeNull();
    expect(commandOf('/nope', COMMANDS)).toBeNull();
    expect(commandOf('please /compact', COMMANDS)).toBeNull();
  });

  it("says why one doesn't run here", () => {
    expect(notHere(commandOf('/vim', COMMANDS)!.command)).toBe('/vim only works in Koda in a terminal.');
    expect(notHere(commandOf('/feedback', COMMANDS)!.command)).toMatch(/isn't available in the app yet/);
    expect(notHere(commandOf('/resume', COMMANDS)!.command)).toBeNull();
    expect(notHere(commandOf('/compact', COMMANDS)!.command)).toBeNull();
  });
});

describe('during a turn', () => {
  const typed = (text: string) => commandOf(text, COMMANDS)!;

  it('holds what starts a turn of its own or puts the session away', () => {
    const waiting = ['/compact', '/review', '/review main', '/init', '/plan sort it', '/diff commit', '/archive'];
    for (const text of waiting) expect(waitsForTurn(typed(text)), text).toBe(true);
    for (const text of ['/status', '/model', '/plan', '/diff', '/goal pause', '/new']) expect(waitsForTurn(typed(text)), text).toBe(false);
  });

  it('knows which commands would lose what follows them', () => {
    for (const text of ['/new', '/compact', '/archive', '/help']) expect(takesNothing(typed(text).command), text).toBe(true);
    for (const text of ['/model', '/diff', '/plan', '/review', '/btw']) expect(takesNothing(typed(text).command), text).toBe(false);
  });
});

describe('before a session', () => {
  it('lists only the commands that work without one', () => {
    const slash = { sign: '/' as const, start: 0, query: '', atStart: true };
    expect(names(menuFor(slash, 'top', SKILLS, START_COMMANDS)[1].items)).toEqual(['/model', '/plan', '> All commands']);
    expect(names(menuFor(slash, 'commands', SKILLS, START_COMMANDS)[0].items)).toEqual(
      ['help', 'key', 'model', 'new', 'plan', 'provider', 'resume', 'skills'].map((n) => `/${n}`),
    );
  });

  it('says why another one waits', () => {
    const why = (typed: string) => notYet(commandOf(typed, COMMANDS)!.command);
    expect(why('/compact')).toBe('/compact works once the session has started. Send a first message to start it.');
    expect(why('/vim')).toBe('/vim only works in Koda in a terminal.');
    expect(why('/clear')).toBeNull();
  });

  it('has each of them handled by the page', () => {
    const page = readFileSync(join(__dirname, '../src/renderer/NewSession.tsx'), 'utf8');
    for (const { name } of START_COMMANDS) expect(page, `/${name} is offered but nothing runs it`).toContain(`'${name}'`);
  });
});

describe('skills', () => {
  it('keeps only the skills a person may pick', () => {
    const listed = [
      { name: 'b', description: '', enabled: true, userInvocable: true, path: '/b', scope: 'user' },
      { name: 'a', description: '', enabled: true, userInvocable: false, path: '/a', scope: 'user' },
      { name: 'c', description: '', enabled: true, userInvocable: true, path: null, scope: 'system' },
    ] as Parameters<typeof pickable>[0];
    expect(pickable(listed).map((s) => s.name)).toEqual(['b', 'c']);
  });

  it('sends a skill part for each $name the text keeps', () => {
    expect(skillParts('use $pdf, then $docs. Not $HOME or a$commit', SKILLS)).toEqual([
      { type: 'skill', name: 'docs', path: '/s/docs/SKILL.md' },
      { type: 'skill', name: 'pdf', path: '/s/pdf/SKILL.md' },
    ]);
  });
});

describe('replaceWord', () => {
  it('puts the pick where the word was, with a space', () => {
    expect(replaceWord('/com', 0, 4, '/compact')).toEqual({ text: '/compact ', cursor: 9 });
    expect(replaceWord('read $p now', 5, 7, '$pdf')).toEqual({ text: 'read $pdf now', cursor: 10 });
  });
});

describe('the shared table', () => {
  // The TUI reads the same table (koda-protocol/src/slash_commands.json).
  it('has every command the app runs handled by the app', () => {
    const renderer = join(__dirname, '../src/renderer');
    const code = ['SessionView.tsx', 'Composer.tsx'].map((f) => readFileSync(join(renderer, f), 'utf8')).join('\n');
    for (const command of COMMANDS.filter((c) => c.where === 'app')) {
      expect(code, `/${command.name} is marked for the app but nothing runs it`).toContain(`'${command.name}'`);
    }
  });

  it('gives /focus its TUI meaning, not yet in the app', () => {
    const focus = COMMANDS.find((c) => c.name === 'focus');
    expect(focus?.where).toBe('later');
    expect(focus?.description).toMatch(/finished turn/);
  });
});

describe('/goal budget', () => {
  it("reads tokens as the TUI does", () => {
    expect(parseTokens('200000')).toBe(200000);
    expect(parseTokens('200k')).toBe(200000);
    expect(parseTokens('1.5M')).toBe(1500000);
    expect(parseTokens('2_000')).toBe(2000);
    expect(parseTokens('lots')).toBeNull();
    expect(parseTokens('0')).toBeNull();
    expect(parseTokens('')).toBeNull();
  });
});

