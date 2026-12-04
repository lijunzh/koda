// Settings' API keys: a row for each provider that needs a key, then WebSearch's.
import { describe, expect, it } from 'vitest';
import { keyRows } from '../src/renderer/ApiKeys';
import type { ModelProviderSummary } from '../src/protocol/types.gen';

const provider = (id: string, requiresApiKey: boolean, hasApiKey = false): ModelProviderSummary =>
  ({ id, name: id.toUpperCase(), baseUrl: '', requiresApiKey, hasApiKey, envKey: `${id.toUpperCase()}_API_KEY` }) as ModelProviderSummary;

describe('keyRows', () => {
  it('lists providers that need a key, then Brave Search for WebSearch', () => {
    const rows = keyRows([provider('anthropic', true, true), provider('ollama', false), provider('openrouter', true)], {
      name: 'Brave Search',
      envKey: 'BRAVE_API_KEY',
      hasApiKey: false,
    });
    expect(rows.map((r) => [r.id, r.set])).toEqual([
      ['anthropic', true],
      ['openrouter', false],
      ['webSearch', false],
    ]);
    expect(rows[2].name).toBe('Brave Search (WebSearch)');
  });

  it('leaves WebSearch out when the server could not say', () => {
    expect(keyRows([provider('anthropic', true)], null).map((r) => r.id)).toEqual(['anthropic']);
  });
});
