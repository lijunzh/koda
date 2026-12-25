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

  it('quotes the start of a long stretch of a file, whose lines it names', () => {
    const long = Array.from({ length: 200 }, (_, i) => `line ${i + 1}`).join('\n');
    const [quote] = commentInput([comment(long, 'Split this', { path: 'a.ts', lines: [1, 200] })]) as Array<{ text: string }>;
    const said = quote.text.split('\n');
    expect(said[0]).toBe('a.ts:1-200');
    expect(said.slice(-2)).toEqual(['> line 60', '> …']);
  });

  it('is told apart again from its text: a rewound message sends its quotes unmarked', () => {
    const parts = commentInput([comment('one\n\ntwo', 'Why?'), comment('x', 'And this?', { path: 'my notes.md', lines: [2, 2] })]);
    const text = (parts as Array<{ text: string }>).map((p) => p.text).join('\n\n');
    expect(quotesIn(text).map((p) => p.quote)).toEqual([true, false, true, false]);
    expect(promptParts(text)).toEqual(parts);
    expect(inputFor(text, [], [])).toEqual(parts);
  });

  it('leaves a prompt without a quote as it was typed', () => {
    for (const text of ['Fix it', 'a\n\n\nb', 'if a > b\n\n  > not at the start', 'said:\n> in the middle\nof it']) {
      expect(promptParts(text), text).toEqual([{ type: 'text', text, typed: true }]);
    }
  });

  it('shows with a blank line between its texts, as the model gets it', () => {
    const content = [{ type: 'text', text: '> one' }, { type: 'text', text: 'Why?' }, { type: 'skill', name: 'review', path: 'p' }];
    const turn = { id: 't', status: 'completed', items: [{ type: 'userMessage', id: 'u', content, clientUserMessageIds: [] }] };
    expect(promptOf(turn as unknown as TurnView)).toBe('> one\n\nWhy? $review');
  });
});

describe('where a comment is', () => {
  it('follows its words as the text around them changes, to the nearest that are the same', () => {
    const at = (text: string, start: number) => locate(text, { start, end: start + 3, anchor: 'abc' });
    expect(at('--abc--', 2)).toEqual({ start: 2, end: 5 });
    expect(at('abc------abc', 7)).toEqual({ start: 9, end: 12 });
    expect(at('abc------abc', 2)).toEqual({ start: 0, end: 3 });
    expect(at('gone', 0)).toBeNull();
  });
});
