// The notes vault in Settings, which the main process reads and writes in
// config.toml through the server.
import { describe, expect, it } from 'vitest';
import { clearNotesVault, type NotesVaultDeps, pickNotesVault, readNotesVault } from '../src/main/notes-vault';

function deps(picked: string | null, stored: string | null = null) {
  const sent: Array<[string, unknown]> = [];
  let vault = stored;
  const all: NotesVaultDeps = {
    request: async (method, params) => {
      sent.push([method, params]);
      if (method === 'config/batchWrite') {
        vault = (params as { edits: Array<{ value: string | null }> }).edits[0].value;
      }
      return { config: vault === null ? {} : { notes_vault: vault } };
    },
    pickFolder: async () => picked,
  };
  return { all, sent };
}

describe('the notes vault', () => {
  it('reads what config.toml names, or nothing', async () => {
    expect(await readNotesVault(deps(null, '~/notes').all)).toBe('~/notes');
    expect(await readNotesVault(deps(null).all)).toBeNull();
  });

  it('saves the folder the user picked in the dialog as notes_vault', async () => {
    const { all, sent } = deps('/Users/me/notes');
    expect(await pickNotesVault(all)).toBe('/Users/me/notes');
    expect(sent).toEqual([
      ['config/batchWrite', { edits: [{ keyPath: 'notes_vault', value: '/Users/me/notes', mergeStrategy: 'replace' }] }],
    ]);
  });

  it('changes nothing when the user cancels the dialog', async () => {
    const { all, sent } = deps(null, '~/notes');
    expect(await pickNotesVault(all)).toBe('~/notes');
    expect(sent.map(([method]) => method)).toEqual(['config/read']);
  });

  it('clears it by removing the key', async () => {
    const { all, sent } = deps(null, '~/notes');
    expect(await clearNotesVault(all)).toBeNull();
    expect(sent).toEqual([['config/batchWrite', { edits: [{ keyPath: 'notes_vault', value: null, mergeStrategy: 'replace' }] }]]);
  });
});
