// Prompt suggestions (`prompt_suggestions` in Koda's config.toml), which
// Settings turns on and off, as Claude Code's Settings > Code does. The
// main process reads and writes it: the page can't touch Koda's config.
// On is the default, so turning them on removes the key.

/** What these actions need: the server. */
export interface PromptSuggestionsDeps {
  request(method: string, params: unknown): Promise<unknown>;
}

/** Whether new sessions suggest the next prompt: on unless config.toml says `false`. */
export async function readPromptSuggestions(deps: PromptSuggestionsDeps): Promise<boolean> {
  const answer = (await deps.request('config/read', {})) as { config?: { prompt_suggestions?: unknown } } | null;
  return answer?.config?.prompt_suggestions !== false;
}

/** Turn them on or off for sessions that start or resume from now; resolves with the setting now. */
export async function setPromptSuggestions(deps: PromptSuggestionsDeps, sent: unknown): Promise<boolean> {
  if (typeof sent !== 'boolean') throw new Error('refused: on or off');
  await deps.request('config/batchWrite', {
    edits: [{ keyPath: 'prompt_suggestions', value: sent ? null : false, mergeStrategy: 'replace' }],
  });
  return sent;
}
