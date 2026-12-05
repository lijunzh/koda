// The hosts sandboxed commands reach or are refused without asking
// (`[sandbox.network.domains]` in Koda's config.toml): those a network
// approval's "Yes, and don't ask again" saved, and any written by hand.
// Settings lists them and removes one. The main process reads and writes
// them: the page can't touch Koda's config. The table is written whole, as a
// host's dots would split a key path.

/** What these actions need: the server. */
export interface NetworkHostsDeps {
  request(method: string, params: unknown): Promise<unknown>;
}

export interface NetworkHost {
  host: string;
  permission: 'allow' | 'deny';
}

async function domains(deps: NetworkHostsDeps): Promise<Record<string, 'allow' | 'deny'>> {
  const answer = (await deps.request('config/read', {})) as { config?: { sandbox?: { network?: { domains?: unknown } } } } | null;
  const found = answer?.config?.sandbox?.network?.domains;
  const out: Record<string, 'allow' | 'deny'> = {};
  if (found && typeof found === 'object') {
    for (const [host, word] of Object.entries(found as Record<string, unknown>)) {
      if (word === 'allow' || word === 'deny') out[host] = word;
    }
  }
  return out;
}

/** The hosts, allowed ones first, each group by name. */
export async function readNetworkHosts(deps: NetworkHostsDeps): Promise<NetworkHost[]> {
  return Object.entries(await domains(deps))
    .map(([host, permission]) => ({ host, permission }))
    .sort((a, b) => (a.permission === b.permission ? a.host.localeCompare(b.host) : a.permission === 'allow' ? -1 : 1));
}

/** Forget `host`: commands ask about it again in sessions that start from now. Resolves with the hosts left. */
export async function removeNetworkHost(deps: NetworkHostsDeps, sent: unknown): Promise<NetworkHost[]> {
  if (typeof sent !== 'string' || !sent) throw new Error('refused: a host');
  const now = await domains(deps);
  if (!(sent in now)) return readNetworkHosts(deps);
  delete now[sent];
  await deps.request('config/batchWrite', {
    edits: [{ keyPath: 'sandbox.network.domains', value: Object.keys(now).length ? now : null, mergeStrategy: 'replace' }],
  });
  return readNetworkHosts(deps);
}
