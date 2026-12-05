// The model new sessions start on (`model_provider`, `model` and
// `model_reasoning_effort` in Koda's config.toml), which the app's model menu
// saves as it changes the session's, as Codex's /model and Koda's TUI
// picker save theirs and Claude Code's /model writes its default. The main
// process writes it: the page can't touch Koda's config.

/** What these actions need: the server. */
export interface DefaultModelDeps {
  request(method: string, params: unknown): Promise<unknown>;
}

export interface DefaultModel {
  provider: string;
  model: string;
  /** Only when it changes: a new model leaves the effort to the model's own default. */
  effort?: string | null;
}

const isText = (v: unknown): v is string => typeof v === 'string' && v.length > 0;

/**
 * Save the default for new sessions. A changed model clears a saved effort
 * unless one is given. Resolves with the server's word when a `-c` value
 * given to this run wins over the file, else null.
 */
export async function saveDefaultModel(deps: DefaultModelDeps, sent: unknown): Promise<string | null> {
  const choice = sent as Partial<DefaultModel> | null;
  if (!choice || !isText(choice.provider) || !isText(choice.model)) throw new Error('refused: a provider and a model');
  if (choice.effort !== undefined && choice.effort !== null && !isText(choice.effort)) throw new Error('refused: an effort');
  const edits = [
    { keyPath: 'model_provider', value: choice.provider, mergeStrategy: 'replace' },
    { keyPath: 'model', value: choice.model, mergeStrategy: 'replace' },
    { keyPath: 'model_reasoning_effort', value: choice.effort ?? null, mergeStrategy: 'replace' },
  ];
  const answer = (await deps.request('config/batchWrite', { edits })) as { status?: string; overriddenMetadata?: { message?: string } } | null;
  return answer?.status === 'okOverridden' ? (answer.overriddenMetadata?.message ?? 'Saved, but a value given to this run wins over it.') : null;
}

/** Save just the effort, for new sessions on the saved model. */
export async function saveDefaultEffort(deps: DefaultModelDeps, sent: unknown): Promise<string | null> {
  if (sent !== null && !isText(sent)) throw new Error('refused: an effort');
  const answer = (await deps.request('config/batchWrite', {
    edits: [{ keyPath: 'model_reasoning_effort', value: sent, mergeStrategy: 'replace' }],
  })) as { status?: string; overriddenMetadata?: { message?: string } } | null;
  return answer?.status === 'okOverridden' ? (answer.overriddenMetadata?.message ?? 'Saved, but a value given to this run wins over it.') : null;
}
