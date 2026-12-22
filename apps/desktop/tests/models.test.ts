// What the model menu calls models and efforts.
import { describe, expect, it } from 'vitest';
import { effortName, modelName } from '../src/renderer/models';

describe('the model menu\'s names', () => {
  it('uses the provider\'s name without "Claude", else the alias, else the id', () => {
    expect(modelName({ id: 'claude-opus-5-6', alias: 'claude-opus', displayName: 'Claude Opus 5.6' })).toBe('Opus 5.6');
    expect(modelName({ id: 'claude-opus-5-6', alias: 'claude-opus' })).toBe('claude-opus');
    expect(modelName({ id: 'qwen3.8-flash-next' })).toBe('qwen3.8-flash-next');
  });

  it('says efforts in words, and one it doesn\'t know as it is', () => {
    expect(['low', 'medium', 'high', 'xhigh', 'max', 'ultra'].map(effortName)).toEqual([
      'Low',
      'Medium',
      'High',
      'Extra',
      'Max',
      'ultra',
    ]);
  });
});
