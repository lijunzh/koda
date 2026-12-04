// Which instruction file the Environment card's Instructions opens: the
// session folder's own, among those the session reads (`NotesEditor.tsx`).
import { describe, expect, it } from 'vitest';
import { folderInstructionFile } from '../src/renderer/NotesEditor';

describe('Instructions', () => {
  it("names the folder's own file, not the global one or a parent's", () => {
    const sources = ['/home/u/.config/koda/AGENTS.md', '/repo/AGENTS.md', '/repo/app/CLAUDE.md'];
    expect(folderInstructionFile(sources, '/repo/app')).toBe('CLAUDE.md');
    expect(folderInstructionFile(sources, '/repo/app/')).toBe('CLAUDE.md');
    expect(folderInstructionFile(sources, '/repo')).toBe('AGENTS.md');
    expect(folderInstructionFile(sources, '/elsewhere')).toBeNull();
    expect(folderInstructionFile(undefined, '/repo')).toBeNull();
  });
});
