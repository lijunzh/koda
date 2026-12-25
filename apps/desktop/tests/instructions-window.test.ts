// The Instructions window's file (`main/instructions.ts`): which one it
// reads, what a save may write, and that the page can name no other.
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { type InstructionsDeps, readInstructions, writeInstructions } from '../src/main/instructions';

function setup() {
  const root = realpathSync(mkdtempSync(path.join(tmpdir(), 'ki-')));
  const folder = path.join(root, 'project');
  const configDir = path.join(root, 'koda');
  mkdirSync(folder);
  mkdirSync(configDir);
  const deps: InstructionsDeps = {
    configDir,
    request: async (method, params) => {
      const { path: file, dataBase64 } = params as { path: string; dataBase64: string };
      if (method === 'session/read') return { session: { cwd: folder } };
      if (method === 'fs/getMetadata') return { isFile: statSync(file).isFile(), sizeBytes: statSync(file).size };
      if (method === 'fs/readFile') return { dataBase64: readFileSync(file).toString('base64') };
      if (method === 'fs/writeFile') return writeFileSync(file, Buffer.from(dataBase64, 'base64'));
      throw new Error(method);
    },
    isFolder: async () => true,
    reveal: () => {},
    openTerminal: async () => {},
  };
  return { root, folder, configDir, deps };
}
const here = { sessionId: 's', scope: 'folder' };
const mine = { sessionId: 's', scope: 'personal' };

describe('the Instructions window', () => {
  it('opens the file Koda reads in the folder: the first there is, a blank one too', async () => {
    const { folder, deps } = setup();
    expect(await readInstructions(deps, here)).toEqual({ file: 'AGENTS.md', text: null, readOnly: null });
    // A folder of that name isn't one, as Koda reads them.
    mkdirSync(path.join(folder, 'AGENTS.override.md'));
    writeFileSync(path.join(folder, 'CLAUDE.md'), 'Use tabs.\n');
    expect(await readInstructions(deps, here)).toMatchObject({ file: 'CLAUDE.md', text: 'Use tabs.\n' });
    writeFileSync(path.join(folder, 'AGENTS.md'), ' \n');
    expect(await readInstructions(deps, here)).toMatchObject({ file: 'AGENTS.md', text: ' \n', readOnly: null });
    // Not UTF-8: a save would change the bytes it can't show.
    writeFileSync(path.join(folder, 'AGENTS.md'), Buffer.from([0x63, 0x61, 0x66, 0xe9]));
    expect(await readInstructions(deps, here)).toMatchObject({ file: 'AGENTS.md', readOnly: 'binary' });
  });

  it('saves only over what it opened', async () => {
    const { folder, deps } = setup();
    const file = path.join(folder, 'AGENTS.md');
    const save = (text: string, base: string | null) => writeInstructions(deps, { ...here, file: 'AGENTS.md', text, base });
    expect(await save('One\n', null)).toBe(true);
    // Made meanwhile, or changed: not written over.
    expect(await save('Two\n', null)).toBe(false);
    expect(await save('Two\n', 'Other\n')).toBe(false);
    expect(readFileSync(file, 'utf8')).toBe('One\n');
    expect(await save('Two\n', 'One\n')).toBe(true);
    expect(readFileSync(file, 'utf8')).toBe('Two\n');
  });

  it("keeps the user's own in Koda's config folder, through a link too", async () => {
    const { root, configDir, folder, deps } = setup();
    expect(await writeInstructions(deps, { ...mine, file: 'AGENTS.md', text: 'Be brief.\n', base: null })).toBe(true);
    expect(readFileSync(path.join(configDir, 'AGENTS.md'), 'utf8')).toBe('Be brief.\n');
    expect(await readInstructions(deps, here)).toMatchObject({ text: null });
    // Kept with other dotfiles and linked: the file it links to is written.
    writeFileSync(path.join(root, 'dotfile.md'), 'Linked.\n');
    symlinkSync(path.join(root, 'dotfile.md'), path.join(configDir, 'AGENTS.override.md'));
    expect(await readInstructions(deps, mine)).toMatchObject({ file: 'AGENTS.override.md', text: 'Linked.\n' });
    expect(await writeInstructions(deps, { ...mine, file: 'AGENTS.override.md', text: 'New.\n', base: 'Linked.\n' })).toBe(true);
    expect(readFileSync(path.join(root, 'dotfile.md'), 'utf8')).toBe('New.\n');
    // A link out of the session's folder isn't followed.
    symlinkSync(path.join(root, 'dotfile.md'), path.join(folder, 'AGENTS.md'));
    await expect(readInstructions(deps, here)).rejects.toThrow(/refused/);
  });

  it("doesn't write through a link to a file that isn't there", async () => {
    const { root, folder, deps } = setup();
    symlinkSync(path.join(root, 'outside.md'), path.join(folder, 'AGENTS.md'));
    await expect(writeInstructions(deps, { ...here, file: 'AGENTS.md', text: 'x', base: null })).rejects.toThrow(/refused/);
    const { configDir } = deps;
    symlinkSync(path.join(root, 'outside.md'), path.join(configDir!, 'AGENTS.md'));
    await expect(writeInstructions(deps, { ...mine, file: 'AGENTS.md', text: 'x', base: null })).rejects.toThrow(/refused/);
    expect(existsSync(path.join(root, 'outside.md'))).toBe(false);
  });

  it('refuses any other file, scope or text', async () => {
    const { deps } = setup();
    const save = { ...here, file: 'AGENTS.md', text: 'x', base: null };
    for (const [sent, why] of [
      [{ ...save, file: '../koda/config.toml' }, /not an instruction file/],
      [{ ...save, ...mine, file: 'config.toml' }, /not an instruction file/],
      [{ ...save, ...mine, file: 'CLAUDE.md' }, /not an instruction file/],
      [{ ...save, scope: 'elsewhere' }, /folder or personal/],
      [{ ...save, text: 3 }, /saved as text/],
      [{ ...save, base: undefined }, /edits were made against/],
    ] as const) {
      await expect(writeInstructions(deps, sent), JSON.stringify(sent)).rejects.toThrow(why);
    }
  });
});
