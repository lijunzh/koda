// Where sessions compact (`model_auto_compact_token_limit` in Koda's
// config.toml, Codex's setting), which the Context card's "Auto-compact at"
// menu sets, as Claude Code's does. The main process reads and writes it:
// the page can't touch Koda's config. Unset is Koda's own: 85% of the window.

/** What these actions need: the server. */
export interface AutoCompactDeps {
  request(method: string, params: unknown): Promise<unknown>;
}

/** The limit in tokens, or null for Koda's own. */
export async function readAutoCompactLimit(deps: AutoCompactDeps): Promise<number | null> {
  const answer = (await deps.request('config/read', {})) as { config?: { model_auto_compact_token_limit?: unknown } } | null;
  const limit = answer?.config?.model_auto_compact_token_limit;
  return typeof limit === 'number' && Number.isInteger(limit) && limit > 0 ? limit : null;
}

/**
 * Set the limit, or null for Koda's own; open sessions take it at once when
 * idle, else once their turn ends. Resolves with the setting now.
 */
export async function setAutoCompactLimit(deps: AutoCompactDeps, sent: unknown): Promise<number | null> {
  if (sent !== null && !(typeof sent === 'number' && Number.isInteger(sent) && sent > 0)) {
    throw new Error('refused: a positive number of tokens, or null');
  }
  await deps.request('config/batchWrite', {
    edits: [{ keyPath: 'model_auto_compact_token_limit', value: sent, mergeStrategy: 'replace' }],
  });
  return sent;
}
