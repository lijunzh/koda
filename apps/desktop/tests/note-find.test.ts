// Finding words in a file or the conversation, and a long note's contents.
import { describe, expect, it } from 'vitest';
import { changedPart, lastUpTo, matchesIn, movedTo } from '../src/renderer/findText';
import { contentsOf } from '../src/renderer/NoteContents';

describe('words found in a text', () => {
  it('are in order, in either case, and never overlap', () => {
    expect(matchesIn('Frost, frost and FROST', 'fRost')).toEqual([0, 7, 17]);
    expect(matchesIn('aaaa', 'aa')).toEqual([0, 2]);
    expect(matchesIn('anything', '')).toEqual([]);
    expect(matchesIn('', 'a')).toEqual([]);
  });

  it('are where they stand, also after a letter whose small one is longer', () => {
    const text = 'İzmir and İstanbul';
    expect(matchesIn(text, 'STANBUL').map((at) => text.slice(at, at + 7))).toEqual(['stanbul']);
    expect(matchesIn('😀 Frost', 'frost')).toEqual([3]);
  });

  it('are found with any kind of space between them', () => {
    expect(matchesIn('about 28\u00a0°F', '28 °f')).toEqual([6]);
    expect(matchesIn('about 28 °F', '28\u00a0°F')).toEqual([6]);
    expect(matchesIn('one\ntwo', 'one two')).toEqual([]);
  });

  it('are followed as the text around them changes', () => {
    const was = 'A picture. Frost, then frost.';
    const second = was.lastIndexOf('frost');
    for (const now of [was, '. Frost, then frost.', 'More. A picture. Frost, then frost.', 'A picture. Frost, then frost. More.']) {
      expect(now.slice(movedTo(was, now, second)), now).toMatch(/^frost\./);
    }
    expect(movedTo(was, 'A picture. Snow.', second)).toBe(11);
    expect(movedTo('aaaa', 'aa', 1)).toBe(1);
    expect(movedTo('abc', '', 2)).toBe(0);
  });

  it('are kept in place by changing only the part that differs', () => {
    for (const [was, now] of [['one two three', 'one 2 three'], ['aaaa', 'aa'], ['', 'new'], ['old', ''], ['same', 'same'], ['ab', 'abab'], ['x\r\ny', 'x\ny']]) {
      const { from, to, insert } = changedPart(was, now);
      expect(was.slice(0, from) + insert + was.slice(to), `${was} -> ${now}`).toBe(now);
    }
    expect(changedPart('one two three', 'one 2 three')).toEqual({ from: 4, to: 7, insert: '2' });
  });

  it('are looked up by where they begin', () => {
    const starts = [0, 5, 5, 9];
    expect([-1, 0, 4, 5, 8, 9, 100].map((at) => lastUpTo(starts, at))).toEqual([-1, 0, 0, 2, 2, 3, 3]);
    expect(lastUpTo([], 3)).toBe(-1);
  });
});

describe("a note's contents", () => {
  const of = (...levels: Array<number | [number, string]>) =>
    contentsOf(levels.map((l, i) => (Array.isArray(l) ? { level: l[0], text: l[1] } : { level: l, text: `h${i}` }))).map((h) => `${h.text}:${h.level}`);

  it('are its headings from three on, no deeper than three levels', () => {
    expect(of(2, 2)).toEqual([]);
    expect(of(2, 3, 2)).toEqual(['h0:0', 'h1:1', 'h2:0']);
    expect(of(3, 4, 5, 6)).toEqual(['h0:0', 'h1:1', 'h2:2', 'h3:2']);
    expect(of(4, 2, 3)).toEqual(['h0:2', 'h1:0', 'h2:1']);
    expect(of(2, [2, ''], 2)).toEqual([]);
  });

  it('leave out the title, when one heading stands above the rest', () => {
    expect(of(1, 2, 3, 2)).toEqual(['h1:0', 'h2:1', 'h3:0']);
    expect(of(1, 2, 2)).toEqual([]);
    // Two of them are parts, and one further down is no title.
    expect(of(1, 2, 1, 2)).toEqual(['h0:0', 'h1:1', 'h2:0', 'h3:1']);
    expect(of(2, 1, 2)).toEqual(['h0:1', 'h1:0', 'h2:1']);
  });
});
