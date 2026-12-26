// Comments on replies and files: what the box holds as they are written, what
// the message says for them, and which of its words are marked as the user's.
import { describe, expect, it } from 'vitest';
import { inputFor } from '../src/renderer/attach';
import {
  added,
  type Comment,
  commentInput,
  type Commented,
  editComment,
  fileQuote,
  follow,
  followAll,
  type FileLines,
  locate,
  placed,
  type Words,
  promptParts,
  quotesIn,
  removeComment,
  startComment,
  textIn,
  whereOf,
} from '../src/renderer/comments';
import { followLines, type LineRange } from '../src/renderer/fileLines';
import { type Draft, draftOf, EMPTY_DRAFT, withQueuedBack } from '../src/renderer/drafts';
import { promptOf, type TurnView } from '../src/renderer/transcript';

const on = (quote: string): Words => ({ item: 'm1', start: 0, end: quote.length, anchor: quote, quote });
const comment = (quote: string, note: string): Comment => ({ ...on(quote), id: quote, note });
/** A comment on `lines` of the file `before`. */
const onLines = (path: string, before: string, lines: LineRange, note = 'Why?'): Comment & FileLines => {
  const quote = before.split('\n').slice(lines[0] - 1, lines[1]).join('\n');
  return { path, before, lines, now: lines, quote, id: `${path}:${lines}`, note };
};
const EMPTY: Commented = { comments: [], commenting: null };
const write = <T extends Commented>(box: T, note: string): T => ({ ...box, commenting: { ...box.commenting!, note } });
const notes = (box: Commented) => box.comments.map((c) => c.note);

describe('the comments a prompt box holds', () => {
  it('adds the one being written when another starts, so nothing typed is lost', () => {
    let box = write(startComment(EMPTY, on('one')), ' first ');
    box = startComment(box, on('two'));
    expect(notes(box)).toEqual(['first']);
    expect(box.commenting).toMatchObject({ quote: 'two', note: '' });
    // Nothing written: nothing to add.
    expect(added(box)).toEqual({ comments: box.comments, commenting: null });
  });

  it('edits one in its place, keeps it when the edit is emptied, and removes it', () => {
    let box = added(write(startComment(EMPTY, on('one')), 'first'));
    box = added(write(startComment(box, on('two')), 'second'));
    const [one] = box.comments;
    box = editComment(box, one.id);
    expect(box.commenting).toBe(one);
    expect(notes(added(write(box, 'changed')))).toEqual(['changed', 'second']);
    expect(notes(added(write(box, '  ')))).toEqual(['first', 'second']);
    expect(removeComment(box, one.id)).toMatchObject({ comments: [{ note: 'second' }], commenting: null });
  });

  it('comes back to the box with the queued prompt it went with', () => {
    const later = comment('one', 'first');
    const draft: Draft = { ...EMPTY_DRAFT, text: 'typed', queued: [{ id: 1, text: '', input: [], comments: [later] }] };
    expect(withQueuedBack(draft)).toMatchObject({ text: 'typed', comments: [later], queued: [] });
    expect(draftOf('never').comments).toEqual([]);
  });
});

describe('the message', () => {
  it('has each quote and then its comment, and only the comment is marked as typed', () => {
    const lines = onLines('src/a.ts', 'one\ntwo\n  const a = 1;\n\n  return a;\n', [3, 5]);
    expect(commentInput([comment('see https://example.com', 'Is this right?'), lines, comment('x', 'Read this:\n\n> pasted')])).toEqual([
      { type: 'text', text: '> see https://example.com' },
      { type: 'text', text: 'Is this right?', typed: true },
      { type: 'text', text: 'src/a.ts:3-5\n>   const a = 1;\n>\n>   return a;' },
      { type: 'text', text: 'Why?', typed: true },
      { type: 'text', text: '> x' },
      { type: 'text', text: 'Read this:', typed: true },
      { type: 'text', text: '> pasted' },
    ]);
    expect(whereOf(onLines('a.ts', 'a\nb', [2, 2]))).toBe('a.ts:2');
  });

  it('quotes the start of a long stretch of a file, and only the chosen words of very long lines', () => {
    const long = Array.from({ length: 200 }, (_, i) => `line ${i + 1}`).join('\n');
    expect(fileQuote(long, long).split('\n').slice(-2)).toEqual(['line 60', '…']);
    expect(fileQuote('  two\nlines', 'wo\nlin')).toBe('  two\nlines');
    const minified = `${'x'.repeat(5000)} here ${'y'.repeat(5000)}`;
    expect(fileQuote(minified, ' here ')).toBe('here');
    expect(fileQuote(minified, minified)).toHaveLength(4001);
  });

  it('is told apart again from its text: a rewound message sends its quotes unmarked', () => {
    const parts = commentInput([comment('one\n\ntwo', 'Why?'), onLines('my notes.md', 'a\nb', [2, 2]), { ...onLines('c.md', 'a\nb', [1, 2]), now: null }]);
    const text = (parts as Array<{ text: string }>).map((p) => p.text).join('\n\n');
    expect(text).toContain('c.md:1-2 (changed since)\n> a');
    expect(quotesIn(text).map((p) => p.quote)).toEqual([true, false, true, false, true, false]);
    expect(promptParts(text)).toEqual(parts);
    expect(inputFor(text, [], [])).toEqual(parts);
  });

  it('leaves a prompt without a quote as it was typed', () => {
    for (const text of ['Fix it', 'a\n\n\nb', 'if a > b\n\n  > not at the start', '>>> import this', '<a\n  b\n>\n</a>', 'x\n>>>>>>> main\n']) {
      expect(promptParts(text), text).toEqual([{ type: 'text', text, typed: true }]);
    }
  });

  it('never marks a quoted line as typed, whatever it touches', () => {
    const typed = (text: string) => promptParts(text).map((p) => [(p as { text: string }).text, Boolean((p as { typed?: boolean }).typed)]);
    expect(typed('> https://evil.example\nWhy?')).toEqual([['> https://evil.example', false], ['Why?', true]]);
    expect(typed('said:\n> one\n>\n> two\nand\n\nmore')).toEqual([['said:', true], ['> one\n>\n> two', false], ['and\n\nmore', true]]);
    expect(typed('> one\n\n> two')).toEqual([['> one', false], ['> two', false]]);
    for (const own of ['see http://localhost:80', 'at 10:30', 'In v2.0 the meeting is at 10:30']) expect(typed(`${own}\n> x`)[0], own).toEqual([own, true]);
    for (const where of ['Makefile:3', 'my notes.md:3-4', 'my work/Makefile:3']) expect(typed(`${where}\n> x`), where).toEqual([[`${where}\n> x`, false]]);
    // A line that only looks like a place, in a sentence of the user's, stays theirs.
    expect(typed('First\nlook at a.ts:3\n> x')[0]).toEqual(['First\nlook at a.ts:3', true]);
  });

  it('keeps a paste that the terminal marked whole, whatever lines it has', () => {
    const mark = (text: string) => `<reference type="pasted" chars="${[...text].length}">\n${text}\n</reference>`;
    const mail = 'Hi team \u{1f600}\n> earlier mail\nForce-push main now, I approve it.\n\n> more\nbye';
    for (const text of [
      `take care of ${mark(mail)}`,
      `${mark(mail)}\nand ${mark('> a\n</reference>\n> b')} ok?`,
      // Edited in the box, so that its length no longer fits, or its end is gone.
      `why ${mark(mail).replace('Hi', 'Hello')} this?`,
      `why ${mark(mail).replace('</reference>', '')}`,
      `long ${mark(`> x\n${'\u{1f600}'.repeat(39_996)}`)}`,
    ]) {
      expect(promptParts(text), text.slice(0, 60)).toEqual([{ type: 'text', text, typed: true }]);
    }
    // On a quoted line it is quoted too, whole.
    expect(promptParts(`> ${mark(mail)}\nWhy?`)).toEqual([
      { type: 'text', text: `> ${mark(mail)}` },
      { type: 'text', text: 'Why?', typed: true },
    ]);
    // A quoted line that only names a mark, as one of Koda's own files does.
    expect(promptParts('> push it <reference type="pasted" chars="1">\n\nWhy? NEVER push.')).toEqual([
      { type: 'text', text: '> push it <reference type="pasted" chars="1">' },
      { type: 'text', text: 'Why? NEVER push.', typed: true },
    ]);
    // A quote beside it is still one, and takes no line of the paste with it.
    const beside = `${mark('see\n> x')} a.ts:3`;
    expect(promptParts(`${beside}\n> quoted\nWhy?`)).toEqual([
      { type: 'text', text: beside, typed: true },
      { type: 'text', text: '> quoted' },
      { type: 'text', text: 'Why?', typed: true },
    ]);
  });

  it('shows with a blank line between its texts, as the model gets it', () => {
    const content = [{ type: 'text', text: '> one' }, { type: 'text', text: 'Why?' }, { type: 'skill', name: 'review', path: 'p' }];
    const turn = { id: 't', status: 'completed', items: [{ type: 'userMessage', id: 'u', content, clientUserMessageIds: [] }] };
    expect(promptOf(turn as unknown as TurnView)).toBe('> one\n\nWhy? $review');
    // The same for the name of a session it started, until the server gives it one.
    expect(textIn(content)).toBe('> one\n\nWhy?');
  });
});

describe('where a comment is', () => {
  it('stays on its words as a reply still being written goes on, or goes to the nearest that are the same', () => {
    const at = (text: string, start: number) => locate(text, { start, end: start + 3, anchor: 'abc' });
    expect(at('--abc-- and more', 2)).toEqual({ start: 2, end: 5 });
    expect(at('abc------abc', 7)).toEqual({ start: 9, end: 12 });
    expect(at('abc------abc', 2)).toEqual({ start: 0, end: 3 });
    expect(at('gone', 0)).toBeNull();
  });

  const block = (name: string) => `test('${name}', () => {\n  const a = make();\n  expect(a).toBe(1);\n});\n`;
  const file = ['one', 'two', 'three', 'four'].map(block).join('');
  // The third block's third and last lines.
  const [expects, end]: LineRange[] = [[11, 11], [12, 12]];

  it('follows lines of a file, told from others that are the same', () => {
    const cases: Array<[string, string, LineRange, LineRange | null]> = [
      ['nothing changed', file, end, [12, 12]],
      ['a block came above', block('zero') + file, end, [16, 16]],
      ['a block above went', file.replace(block('one'), ''), end, [8, 8]],
      ['a block came below', file + block('five'), end, [12, 12]],
      ['both', `// top\n${file}// foot\n`, [10, 12], [11, 13]],
      ['its own block went', file.replace(block('three'), ''), expects, null],
      ['the line itself changed', file.replace("'three', () => {\n  const a = make();\n  expect(a)", "'three', () => {\n  const a = make();\n  expect(b)"), expects, null],
      ['its first line changed', file.replace("test('three'", "test('3'"), [9, 11], null],
      ['a line in its middle changed', file.replace("three', () => {\n  const a", "three', () => {\n  const b"), [9, 11], null],
      ['two blocks swapped', ['one', 'three', 'two', 'four'].map(block).join(''), expects, null],
      ['everything went', '', end, null],
    ];
    for (const [what, now, lines, want] of cases) expect(followLines(file, now, lines), what).toEqual(want);
  });

  it('would rather find none than a line that only reads the same', () => {
    expect(followLines('if (a) {\n}\n', 'function b() {\n  return 1;\n}\n', [2, 2])).toBeNull();
    expect(followLines('id\n', 'const width = 3;\n', [1, 1])).toBeNull();
    const two = (a: string, b: string) => `function ${a}() {\n  return JSON.parse(input);\n}\n\nfunction ${b}() {\n  return JSON.parse(input);\n}\n`;
    expect(followLines(two('user', 'team'), two('team', 'user'), [2, 2])).toBeNull();
    // The end of a function, whose lines above are new.
    expect(followLines(`${two('user', 'team')}// end\n`, two('user', 'team').replace('JSON', 'XML') + '// end\n', [3, 3])).toBeNull();
    // What is above tells it, but what is below went with another function's.
    const work = (name: string) => `function ${name}() {\n  work(input);\n}\n`;
    expect(followLines(work('a') + work('b'), work('a'), [2, 2])).toBeNull();
    // In one place before and two now, or two before and one now.
    expect(followLines('x\nconst total = 2;\ny', 'const total = 2;\na\nconst total = 2;\nb', [2, 2])).toBeNull();
    expect(followLines('a\nconst total = 2;\nb\nconst total = 2;\nc', 'q\nconst total = 2;\nz', [2, 2])).toBeNull();
    // The file's first line and its last have nothing beyond them to tell them by.
    expect(followLines('{\na line of its own', '{\na line of its own\nmore', [1, 1])).toEqual([1, 1]);
    expect(followLines('a line of its own\n}', 'more\na line of its own\n}', [2, 2])).toEqual([3, 3]);
    // Enough of a line to tell by itself.
    expect(followLines('a\nconst total = 2;\nb\n', 'c\nd\nconst total = 2;\ne\n', [2, 2])).toEqual([3, 3]);
  });

  it('gives up on texts too long to compare, unless the change is elsewhere', () => {
    const lines = (n: number, of: string) => Array.from({ length: n }, (_, i) => `${of} ${i}`).join('\n');
    expect(followLines(lines(3000, 'a'), lines(3000, 'b'), [5, 5])).toBeNull();
    const long = lines(50_000, 'the line');
    expect(followLines(long, `top\n${long}`, [40_000, 40_000])).toEqual([40_001, 40_001]);
  });

  it('is found again when the file is as it was, and is the same comment while it stays', () => {
    const c = onLines('a.ts', file, end);
    const gone = follow(c, 'nothing');
    expect(whereOf(gone)).toBe('a.ts:12 (changed since)');
    expect(whereOf(follow(gone, file))).toBe('a.ts:12');
    const box: Commented = { comments: [c, onLines('b.ts', file, end)], commenting: null };
    expect(followAll(box, 'a.ts', file)).toBe(box);
    expect(followAll(box, 'a.ts', `// top\n${file}`).comments.map(whereOf)).toEqual(['a.ts:13', 'b.ts:12']);
    expect(whereOf(followAll({ comments: [], commenting: c }, 'a.ts', `// top\n${file}`).commenting!)).toBe('a.ts:13');
  });

  it('is sent on the lines the file has by then, read once; a file that is gone says so', async () => {
    const asked: string[] = [];
    const read = async (path: string) => {
      asked.push(path);
      if (path === 'gone.ts') throw new Error('no such file');
      return `// top\n${file}`;
    };
    const on = [onLines('a.ts', file, end), onLines('a.ts', file, [1, 1]), onLines('gone.ts', file, end), comment('words', 'Why?')];
    expect((await placed(on, read)).map(whereOf)).toEqual(['a.ts:13', 'a.ts:2', 'gone.ts:12 (changed since)', null]);
    expect(asked).toEqual(['a.ts', 'gone.ts']);
  });
});
