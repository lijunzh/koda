// The model new sessions start on, which the app's model menu saves in
// config.toml through the server, as Codex's /model does.
import { describe, expect, it } from 'vitest';
import { type DefaultModelDeps, saveDefaultEffort, saveDefaultModel } from '../src/main/default-model';

function deps(answer: unknown = { status: 'ok' }) {
  const sent: Array<[string, unknown]> = [];
  const all: DefaultModelDeps = {
    request: async (method, params) => {
      sent.push([method, params]);
      return answer;
    },
  };
  return { all, sent };
}

describe('the default model', () => {
  it('saves the provider and model, clearing a saved effort unless one comes', async () => {
    const { all, sent } = deps();
    expect(await saveDefaultModel(all, { provider: 'lm-studio', model: 'qwen3.8-flash-next' })).toBeNull();
    expect(sent).toEqual([
      [
        'config/batchWrite',
        {
          edits: [
            { keyPath: 'model_provider', value: 'lm-studio', mergeStrategy: 'replace' },
            { keyPath: 'model', value: 'qwen3.8-flash-next', mergeStrategy: 'replace' },
            { keyPath: 'model_reasoning_effort', value: null, mergeStrategy: 'replace' },
          ],
        },
      ],
    ]);
    await saveDefaultModel(all, { provider: 'anthropic', model: 'claude-haiku-5-5', effort: 'high' });
    expect((sent[1][1] as { edits: Array<{ value: unknown }> }).edits[2].value).toBe('high');
  });

  it("says so when a value given to this run wins, as Codex's TUI warns", async () => {
    const { all } = deps({ status: 'okOverridden', overriddenMetadata: { message: 'Saved, but `-c model=x` wins.' } });
    expect(await saveDefaultModel(all, { provider: 'lm-studio', model: 'm' })).toBe('Saved, but `-c model=x` wins.');
  });

  it('saves an effort alone, and refuses what is not a choice', async () => {
    const { all, sent } = deps();
    await saveDefaultEffort(all, 'xhigh');
    expect((sent[0][1] as { edits: unknown[] }).edits).toEqual([{ keyPath: 'model_reasoning_effort', value: 'xhigh', mergeStrategy: 'replace' }]);
    await expect(saveDefaultModel(all, { provider: '', model: 'm' })).rejects.toThrow(/a provider and a model/);
    await expect(saveDefaultEffort(all, 5)).rejects.toThrow(/an effort/);
  });
});
