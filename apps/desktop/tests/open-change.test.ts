// A change in the conversation: its lines counted, one file named as
// Claude's row names it, and found in Changes by its path.
import { describe, expect, it } from 'vitest';
import { fileFor } from '../src/renderer/ReviewPanel';
import { diffCounts, editsOf, lookupLabel } from '../src/renderer/transcript';

const call = (path: string, diff: string, type = 'update', status = 'completed') =>
  ({ type: 'toolCall', id: path + diff.length, tool: 'Edit', status, changes: [{ path, kind: { type }, diff }] }) as never;

describe('changes in the conversation', () => {
  it('counts the lines a change adds and removes', () => {
    expect(diffCounts('@@ -1,2 +1,2 @@\n-hello\n+hello, world\n keep\n', false)).toEqual({ added: 1, removed: 1 });
    expect(diffCounts('--- a/x\n+++ b/x\n@@ -1 +1,2 @@\n a\n+b\n', false)).toEqual({ added: 1, removed: 0 });
    // A new file's change is its content.
    expect(diffCounts('one\ntwo\nthree\n', true)).toEqual({ added: 3, removed: 0 });
  });

  it('adds up a file edited twice, and leaves out what failed', () => {
    const edits = editsOf([
      call('/p/a.ts', '@@ -1 +1 @@\n-x\n+y\n'),
      call('/p/a.ts', '@@ -2 +2,2 @@\n z\n+w\n'),
      call('/p/new.ts', 'line\n', 'add'),
      call('/p/bad.ts', '@@ -1 +1 @@\n-x\n+y\n', 'update', 'failed'),
    ]);
    expect(edits).toEqual([
      { path: '/p/a.ts', added: 2, removed: 1, created: false },
      { path: '/p/new.ts', added: 1, removed: 0, created: true },
    ]);
  });

  it('names one changed file, as Claude does, and counts several', () => {
    const counts = { read: 0, search: 0, list: 0, command: 2, edit: 1 };
    expect(lookupLabel(counts, false, [{ path: '/p/side-chat.ts', added: 61, removed: 0, created: true }])).toBe(
      'Ran 2 commands, created side-chat.ts',
    );
    expect(lookupLabel({ ...counts, edit: 2 }, false, [
      { path: '/p/a', added: 1, removed: 0, created: false },
      { path: '/p/b', added: 1, removed: 0, created: false },
    ])).toBe('Ran 2 commands, edited 2 files');
    expect(lookupLabel(counts, true, [{ path: '/p/a', added: 1, removed: 0, created: false }])).toBe(
      'Running 2 commands, editing 1 file…',
    );
  });

  it("finds a file in Changes by the change's path, absolute or not", () => {
    const files = [{ path: 'src/app.ts' }, { path: 'app.ts' }];
    expect(fileFor(files, '/home/me/repo/src/app.ts')?.path).toBe('src/app.ts');
    expect(fileFor(files, 'app.ts')?.path).toBe('app.ts');
    expect(fileFor(files, '/elsewhere/other.ts')).toBeUndefined();
  });
});
