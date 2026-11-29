// The user's notes vault (`notes_vault` in Koda's config.toml), which
// Settings shows and changes. The main process does it: the page can't read
// or write Koda's config (an MCP server's command or a provider's endpoint
// is in there), so it asks for these three actions only, and a vault is a
// folder the user picked in the system's dialog, never a path the page made
// up, since writing there is what Koda then asks about.

/** What these actions need: the server, and the system's folder dialog. */
export interface NotesVaultDeps {
  request(method: string, params: unknown): Promise<unknown>;
  /** The folder the user picked, or `null` if they cancelled. */
  pickFolder(): Promise<string | null>;
}

interface ConfigShape {
  config?: { notes_vault?: unknown };
}

const vaultOf = (answer: unknown): string | null => {
  const value = (answer as ConfigShape | null)?.config?.notes_vault;
  return typeof value === 'string' ? value : null;
};

/** The notes vault config.toml names, as written there, or `null`. */
export async function readNotesVault(deps: Pick<NotesVaultDeps, 'request'>): Promise<string | null> {
  return vaultOf(await deps.request('config/read', {}));
}

function save(deps: NotesVaultDeps, value: string | null): Promise<unknown> {
  return deps.request('config/batchWrite', {
    edits: [{ keyPath: 'notes_vault', value, mergeStrategy: 'replace' }],
  });
}

/**
 * Ask the user for their notes vault in the system's dialog and save it.
 * Resolves with the vault now set: the new one, or the old one if they
 * cancelled.
 */
export async function pickNotesVault(deps: NotesVaultDeps): Promise<string | null> {
  const folder = await deps.pickFolder();
  if (!folder) return readNotesVault(deps);
  return vaultOf(await save(deps, folder));
}

/** Forget the notes vault. Resolves with `null`, the vault now set. */
export async function clearNotesVault(deps: NotesVaultDeps): Promise<string | null> {
  return vaultOf(await save(deps, null));
}
