// The commands that leave the sandbox without asking, by repository
// (`[sandbox.commands]` in Koda's config.toml): those an approval's "don't
// ask again" kept, and any written by hand. Settings lists them and removes
// one. As with the network's hosts, the main process reads and writes them,
// and the table whole, as a folder's dots would split a key path.
import type { NetworkHostsDeps } from './network-hosts';

export interface AllowedCommand {
  repository: string;
  /** `git push`, or `git commit *` for every command that starts so. */
  command: string;
}

async function table(deps: NetworkHostsDeps): Promise<Record<string, string[]>> {
  const answer = (await deps.request('config/read', {})) as { config?: { sandbox?: { commands?: unknown } } } | null;
  const out: Record<string, string[]> = {};
  for (const [repository, rules] of Object.entries((answer?.config?.sandbox?.commands ?? {}) as Record<string, unknown>)) {
    if (Array.isArray(rules)) out[repository] = rules.filter((rule): rule is string => typeof rule === 'string');
  }
  return out;
}

/** The commands, by repository and then by name. */
export async function readAllowedCommands(deps: NetworkHostsDeps): Promise<AllowedCommand[]> {
  return Object.entries(await table(deps))
    .flatMap(([repository, rules]) => rules.map((command) => ({ repository, command })))
    .sort((a, b) => a.repository.localeCompare(b.repository) || a.command.localeCompare(b.command));
}

/** Forget one: Koda asks about it again. Resolves with those left. */
export async function removeAllowedCommand(deps: NetworkHostsDeps, sent: unknown): Promise<AllowedCommand[]> {
  const { repository, command } = (sent ?? {}) as Partial<AllowedCommand>;
  if (typeof repository !== 'string' || typeof command !== 'string') throw new Error('refused: a repository and a command');
  const now = await table(deps);
  if (!now[repository]?.includes(command)) return readAllowedCommands(deps);
  now[repository] = now[repository].filter((rule) => rule !== command);
  if (now[repository].length === 0) delete now[repository];
  await deps.request('config/batchWrite', {
    edits: [{ keyPath: 'sandbox.commands', value: Object.keys(now).length ? now : null, mergeStrategy: 'replace' }],
  });
  return readAllowedCommands(deps);
}
