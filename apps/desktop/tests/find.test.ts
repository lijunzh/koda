// Search in the Changes pane: where the text occurs in the shown lines.
import { describe, expect, it } from 'vitest';
import { parseDiff } from '../src/renderer/diffs';
import { findMatches, pieces } from '../src/renderer/find';

const files = parseDiff(
  [
    '--- a/src/app.ts',
    '+++ b/src/app.ts',
    '@@ -1,3 +1,3 @@ greet',
    ' const greet = "hello";',
    '-console.log(Greet, greet);',
    '+console.log(greet);',
    '--- /dev/null',
    '+++ b/notes.md',
    '@@ -0,0 +1,1 @@',
    '+Say GREET twice: greetgreet',
    '',
  ].join('\n'),
);

describe('search in the changes', () => {
  it('finds every occurrence in order, ignoring case, and never in a hunk row', () => {
    expect(findMatches(files, 'greet')).toEqual([
      { path: 'src/app.ts', line: 1, start: 6 },
      { path: 'src/app.ts', line: 2, start: 12 },
      { path: 'src/app.ts', line: 2, start: 19 },
      { path: 'src/app.ts', line: 3, start: 12 },
      { path: 'notes.md', line: 1, start: 4 },
      { path: 'notes.md', line: 1, start: 17 },
      { path: 'notes.md', line: 1, start: 22 },
    ]);
    expect(findMatches(files, '')).toEqual([]);
    expect(findMatches(files, 'nowhere')).toEqual([]);
  });

  it('cuts a line where the text occurs, keeping its own case', () => {
    expect(pieces('console.log(Greet, greet);', 'greet')).toEqual([
      { text: 'console.log(', match: false, start: 0 },
      { text: 'Greet', match: true, start: 12 },
      { text: ', ', match: false, start: 17 },
      { text: 'greet', match: true, start: 19 },
      { text: ');', match: false, start: 24 },
    ]);
    expect(pieces('aa', 'a').map((p) => p.match)).toEqual([true, true]);
    expect(pieces('plain', '')).toEqual([{ text: 'plain', match: false, start: 0 }]);
    expect(pieces('', 'x')).toEqual([{ text: '', match: false, start: 0 }]);
  });

  it('knows a new file, a removed one and a changed one', () => {
    const removed = parseDiff('--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\n');
    expect([...files, ...removed].map((f) => [f.path, f.status])).toEqual([
      ['src/app.ts', 'modified'],
      ['notes.md', 'added'],
      ['gone.txt', 'deleted'],
    ]);
  });
});
