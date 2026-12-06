// The session folder's instruction file, as Claude Code's desktop app shows
// its `CLAUDE.md` under the Environment card's Instructions.

/** The session folder's own instruction file among `sources`, by its name there; none, null. */
export function folderInstructionFile(sources: readonly string[] | null | undefined, folder: string | null): string | null {
  if (!folder || !sources) return null;
  const base = folder.replace(/\/+$/, '');
  for (const source of sources) {
    const at = source.lastIndexOf('/');
    if (source.slice(0, at) === base) return source.slice(at + 1);
  }
  return null;
}
