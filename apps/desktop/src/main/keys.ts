// Settings' API keys. A key is the user's account: the page never sends the
// key requests itself (`relay.ts` refuses them). It asks here, where a key
// is stored only for a provider the server lists, and removing one, which
// can't be undone from the app, waits for the user's yes in a system dialog.

/** Where a key goes: a provider's id, or `webSearch` for Brave Search. */
export type KeyTarget = string;

export interface KeyDeps {
  request(method: string, params: unknown): Promise<unknown>;
  /** Whether the user confirmed removing the stored key for `name`. */
  confirmRemove(name: string, envKey: string): Promise<boolean>;
}

interface Target {
  name: string;
  envKey: string;
  set: { method: string; params: Record<string, string> };
  remove: { method: string; params: Record<string, string> };
}

/** What `target` names, from the server's own lists; a refusal otherwise. */
async function targetOf(deps: KeyDeps, target: unknown): Promise<Target> {
  if (typeof target !== 'string' || !target) throw new Error('refused: a provider id');
  if (target === 'webSearch') {
    const read = (await deps.request('webSearch/apiKey/read', {})) as { name: string; envKey: string };
    return {
      name: read.name,
      envKey: read.envKey,
      set: { method: 'webSearch/apiKey/set', params: {} },
      remove: { method: 'webSearch/apiKey/remove', params: {} },
    };
  }
  const listed = (await deps.request('modelProvider/list', {})) as {
    data?: Array<{ id: string; name: string; envKey: string; requiresApiKey: boolean }>;
  };
  const provider = listed.data?.find((p) => p.id === target && p.requiresApiKey);
  if (!provider) throw new Error('refused: a provider the server lists as taking a key');
  const params = { providerId: provider.id };
  return {
    name: provider.name,
    envKey: provider.envKey,
    set: { method: 'modelProvider/apiKey/set', params },
    remove: { method: 'modelProvider/apiKey/remove', params },
  };
}

/** Store `apiKey` for `target`. */
export async function setApiKey(deps: KeyDeps, target: unknown, apiKey: unknown): Promise<void> {
  if (typeof apiKey !== 'string' || !apiKey.trim() || apiKey.length > 4096) throw new Error('refused: a key');
  const { set } = await targetOf(deps, target);
  await deps.request(set.method, { ...set.params, apiKey: apiKey.trim() });
}

/** Forget the stored key for `target` once the user confirms it. Whether it was removed. */
export async function removeApiKey(deps: KeyDeps, target: unknown): Promise<boolean> {
  const { name, envKey, remove } = await targetOf(deps, target);
  if (!(await deps.confirmRemove(name, envKey))) return false;
  await deps.request(remove.method, remove.params);
  return true;
}
