// The Prompt suggestions switch: read from and written to Koda's config by
// the main process, on unless the file says `false`.
import { describe, expect, it } from 'vitest';
import { readPromptSuggestions, setPromptSuggestions } from '../src/main/prompt-suggestions';

function server(config: Record<string, unknown>) {
  const asked: Array<[string, unknown]> = [];
  return {
    asked,
    deps: {
      request: async (method: string, params: unknown) => {
        asked.push([method, params]);
        return method === 'config/read' ? { config } : {};
      },
    },
  };
}

describe('prompt suggestions setting', () => {
  it('is on unless the config says false', async () => {
    expect(await readPromptSuggestions(server({}).deps)).toBe(true);
    expect(await readPromptSuggestions(server({ prompt_suggestions: true }).deps)).toBe(true);
    expect(await readPromptSuggestions(server({ prompt_suggestions: false }).deps)).toBe(false);
  });

  it('writes false to turn them off, and removes the key to turn them on', async () => {
    const off = server({});
    expect(await setPromptSuggestions(off.deps, false)).toBe(false);
    expect(off.asked).toEqual([
      ['config/batchWrite', { edits: [{ keyPath: 'prompt_suggestions', value: false, mergeStrategy: 'replace' }] }],
    ]);
    const on = server({});
    await setPromptSuggestions(on.deps, true);
    expect(on.asked[0][1]).toEqual({ edits: [{ keyPath: 'prompt_suggestions', value: null, mergeStrategy: 'replace' }] });
  });

  it('refuses anything but on or off', async () => {
    for (const sent of ['false', 0, null, undefined, {}]) {
      await expect(setPromptSuggestions(server({}).deps, sent)).rejects.toThrow('refused');
    }
  });
});
