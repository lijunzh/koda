// Finding words in a file or the conversation, and a long note's contents.
import { describe, expect, it } from 'vitest';
import { lastUpTo, matchesIn } from '../src/renderer/findText';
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
