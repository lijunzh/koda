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
  followComments,
  locate,
  promptParts,
  quotesIn,
  removeComment,
  type Selected,
  startComment,
  whereOf,
} from '../src/renderer/comments';
import { type Draft, draftOf, EMPTY_DRAFT, withQueuedBack } from '../src/renderer/drafts';
import { promptOf, type TurnView } from '../src/renderer/transcript';

const on = (quote: string, more: Partial<Selected> = {}): Selected => ({ item: 'm1', start: 0, end: quote.length, anchor: quote, quote, ...more });
const comment = (quote: string, note: string, more: Partial<Comment> = {}): Comment => ({ ...on(quote), id: quote, note, ...more });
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
    const lines = comment('  const a = 1;\n\n  return a;', 'Why?', { item: undefined, path: 'src/a.ts', lines: [3, 5] });
    expect(commentInput([comment('see https://example.com', 'Is this right?'), lines])).toEqual([
      { type: 'text', text: '> see https://example.com' },
      { type: 'text', text: 'Is this right?', typed: true },
      { type: 'text', text: 'src/a.ts:3-5\n>   const a = 1;\n>\n>   return a;' },
      { type: 'text', text: 'Why?', typed: true },
    ]);
    expect(whereOf({ path: 'a.ts', lines: [4, 4] })).toBe('a.ts:4');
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
    const parts = commentInput([comment('one\n\ntwo', 'Why?'), comment('x', 'And this?', { path: 'my notes.md', lines: [2, 2] })]);
    const text = (parts as Array<{ text: string }>).map((p) => p.text).join('\n\n');
    expect(quotesIn(text).map((p) => p.quote)).toEqual([true, false, true, false]);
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
    // A line that only looks like a place, in a sentence of the user's, stays theirs.
    expect(typed('First\nlook at a.ts:3\n> x')[0]).toEqual(['First\nlook at a.ts:3', true]);
  });

  it('shows with a blank line between its texts, as the model gets it', () => {
    const content = [{ type: 'text', text: '> one' }, { type: 'text', text: 'Why?' }, { type: 'skill', name: 'review', path: 'p' }];
    const turn = { id: 't', status: 'completed', items: [{ type: 'userMessage', id: 'u', content, clientUserMessageIds: [] }] };
    expect(promptOf(turn as unknown as TurnView)).toBe('> one\n\nWhy? $review');
  });
});

describe('where a comment is', () => {
  it('says the lines it has moved to, for the file it is on', () => {
    const c = comment('b', 'Why?', { path: 'a.ts', lines: [2, 2] });
    const box: Commented = { comments: [c, { ...c, id: 'other', path: 'b.ts' }], commenting: null };
    const to = (n: number) => () => ({ start: n, end: n + 1, lines: [n, n] as [number, number] });
    expect(followComments(box, 'a.ts', to(5)).comments.map(whereOf)).toEqual(['a.ts:5', 'b.ts:2']);
    expect(followComments(box, 'a.ts', () => null)).toBe(box);
    const same = () => ({ start: c.start, end: c.end, lines: c.lines });
    expect(followComments(box, 'a.ts', same)).toBe(box);
  });

  it('follows its words as the text around them changes, to the nearest that are the same', () => {
    const at = (text: string, start: number) => locate(text, { start, end: start + 3, anchor: 'abc' });
    expect(at('--abc--', 2)).toEqual({ start: 2, end: 5 });
    expect(at('abc------abc', 7)).toEqual({ start: 9, end: 12 });
    expect(at('abc------abc', 2)).toEqual({ start: 0, end: 3 });
    expect(at('gone', 0)).toBeNull();
  });
});
