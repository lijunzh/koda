// Settings' API keys go through the main process (`main/keys.ts`): only to a
// provider the server lists as taking one, and a removal waits for a yes.
import { describe, expect, it } from 'vitest';
import { removeApiKey, setApiKey } from '../src/main/keys';

function deps(confirm = true) {
  const sent: Array<[string, unknown]> = [];
  return {
    sent,
    request: async (method: string, params: unknown) => {
      if (method === 'modelProvider/list')
        return {
          data: [
            { id: 'openrouter', name: 'OpenRouter', envKey: 'OPENROUTER_API_KEY', requiresApiKey: true },
            { id: 'ollama', name: 'Ollama', envKey: '', requiresApiKey: false },
          ],
        };
      if (method === 'webSearch/apiKey/read') return { name: 'Brave Search', envKey: 'BRAVE_API_KEY', hasApiKey: false };
      sent.push([method, params]);
      return {};
    },
    confirmRemove: async () => confirm,
  };
}

describe('API keys', () => {
  it("stores a key for a listed provider, or WebSearch's", async () => {
    const d = deps();
    await setApiKey(d, 'openrouter', ' k1 ');
    await setApiKey(d, 'webSearch', 'k2');
    expect(d.sent).toEqual([
      ['modelProvider/apiKey/set', { providerId: 'openrouter', apiKey: 'k1' }],
      ['webSearch/apiKey/set', { apiKey: 'k2' }],
    ]);
  });

  it("refuses a provider the server doesn't list as taking a key, and an empty key", async () => {
    const d = deps();
    await expect(setApiKey(d, 'ollama', 'k')).rejects.toThrow(/refused/);
    await expect(setApiKey(d, 'nope', 'k')).rejects.toThrow(/refused/);
    await expect(setApiKey(d, 'openrouter', '  ')).rejects.toThrow(/refused/);
    await expect(setApiKey(d, { id: 'openrouter' }, 'k')).rejects.toThrow(/refused/);
    expect(d.sent).toEqual([]);
  });

  it('removes a key only once the user confirms it', async () => {
    const no = deps(false);
    expect(await removeApiKey(no, 'openrouter')).toBe(false);
    expect(no.sent).toEqual([]);
    const yes = deps(true);
    expect(await removeApiKey(yes, 'webSearch')).toBe(true);
    expect(yes.sent).toEqual([['webSearch/apiKey/remove', {}]]);
  });
});
