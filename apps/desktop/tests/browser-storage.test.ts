// Where the Browser keeps cookies (`main/browser-storage.ts`), as Claude's
// Keep cookies: Until quit in memory, Shared per project, Per session, and
// what a change deletes.
import { describe, expect, it } from 'vitest';
import {
  keepCookies,
  MEMORY_PARTITION,
  owner,
  parseStored,
  partitionFor,
  savedFolder,
  SESSION_BROWSERS_KEPT,
  unused,
  used,
} from '../src/main/browser-storage';

const a = { sessionId: 'AAA-1', folder: '/work/app' };
const b = { sessionId: 'bbb-2', folder: '/work/app' };
const other = { sessionId: 'ccc-3', folder: '/work/site' };

describe('partitionFor', () => {
  it('keeps nothing until quit, in one session in memory', () => {
    expect(partitionFor('none', a)).toBe(MEMORY_PARTITION);
    expect(savedFolder(MEMORY_PARTITION)).toBeNull();
  });

  it('shares a saved browser between a project’s sessions, not across projects', () => {
    expect(partitionFor('shared', a)).toBe(partitionFor('shared', b));
    expect(partitionFor('shared', a)).not.toBe(partitionFor('shared', other));
    expect(partitionFor('shared', a)).toMatch(/^persist:koda-browser-project-[0-9a-f]{16}$/);
    // No folder, no project to share with: in memory.
    expect(partitionFor('shared', { sessionId: 'x', folder: null })).toBe(MEMORY_PARTITION);
  });

  it('gives each session its own, in lower case as Electron names the folder', () => {
    expect(partitionFor('session', a)).toBe('persist:koda-browser-session-aaa-1');
    expect(partitionFor('session', a)).not.toBe(partitionFor('session', b));
    expect(savedFolder(partitionFor('session', a))).toBe('koda-browser-session-aaa-1');
  });
});

describe('unused', () => {
  const project = savedFolder(partitionFor('shared', a))!;
  const session = savedFolder(partitionFor('session', a))!;

  it('deletes what the earlier setting saved', () => {
    expect([unused(project, 'none'), unused(session, 'none')]).toEqual([true, true]);
    expect([unused(project, 'shared'), unused(session, 'shared')]).toEqual([false, true]);
    expect([unused(project, 'session'), unused(session, 'session')]).toEqual([true, false]);
  });

  it('never touches a folder that isn’t the Browser’s', () => {
    expect(unused('launch-preview-static', 'none')).toBe(false);
    expect(unused('koda-browser', 'none')).toBe(false);
  });
});

describe('used', () => {
  it('puts the session last and drops the least recently used past the cap', () => {
    expect(used(['x', 'y'], 'x')).toEqual({ sessions: ['y', 'x'], dropped: [] });
    const many = Array.from({ length: SESSION_BROWSERS_KEPT }, (_, i) => `s${i}`);
    expect(SESSION_BROWSERS_KEPT).toBe(32);
    const next = used(many, 'new');
    expect(next.dropped).toEqual(['s0']);
    expect(next.sessions).toHaveLength(32);
    expect(next.sessions.at(-1)).toBe('new');
  });
});

describe('what is stored and sent', () => {
  it('reads the file, and the default for anything it can’t', () => {
    expect(parseStored('{"keepCookies":"session","sessions":["a","../b",3]}')).toEqual({ keepCookies: 'session', sessions: ['a'] });
    expect(parseStored('{"keepCookies":"forever"}')).toEqual({ keepCookies: 'none', sessions: [] });
    expect(parseStored(null)).toEqual({ keepCookies: 'none', sessions: [] });
  });

  it('refuses a setting or an owner it doesn’t know', () => {
    expect(keepCookies('shared')).toBe('shared');
    expect(() => keepCookies('always')).toThrow(/none, shared or session/);
    expect(owner({ sessionId: 'abc-1', folder: null })).toEqual({ sessionId: 'abc-1', folder: null });
    expect(() => owner({ sessionId: '../x', folder: '/a' })).toThrow(/belongs to a session/);
    expect(() => owner({ sessionId: 'abc', folder: 3 })).toThrow(/folder/);
  });
});
