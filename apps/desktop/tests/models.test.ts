// What the model menu calls models and efforts.
import { describe, expect, it } from 'vitest';
import { effortName, menuModels, modelName, otherModels } from '../src/renderer/models';

describe('the model menu\'s models', () => {
  const opus = { id: 'claude-opus-5-6', alias: 'claude-opus', displayName: 'Claude Opus 5.6' };
  const newer = {
    id: 'claude-opus-6',
    alias: 'claude-opus',
    displayName: 'Claude Opus 6',
    supportedReasoningEfforts: ['low', 'high'],
    defaultReasoningEffort: 'low',
  };

  it('finds the model in use by its id, or by its alias where that is all there is', () => {
    expect(menuModels([opus], 'claude-opus-5-6', 'claude-opus').current).toBe(opus);
    expect(menuModels([opus], 'claude-opus').current).toBe(opus);
  });

  it('keeps a session on the model it runs once its alias names a newer one, which can be picked', () => {
    const { choices, current } = menuModels([newer], 'claude-opus-5-6', 'claude-opus');
    expect(current).toEqual({ id: 'claude-opus-5-6', supportedReasoningEfforts: ['low', 'high'] });
    // Last, so the others keep their number keys.
    expect(choices).toEqual([newer, current]);
    expect(modelName(current!)).toBe('claude-opus-5-6');
  });
});

describe('a model the provider doesn\'t list', () => {
  it('leads the menu', () => {
    const listed = [{ id: 'other' }];
    expect(menuModels(listed, 'loaded-by-hand').choices.map((m) => m.id)).toEqual(['loaded-by-hand', 'other']);
  });
});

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

describe('the models under "More models"', () => {
  const provider = (id: string, requiresApiKey: boolean) => ({ id, name: id, baseUrl: '', envKey: '', requiresApiKey, hasApiKey: requiresApiKey });
  const labels = (lists: Parameters<typeof otherModels>[0]['lists'], onLocal = false) =>
    otherModels({ lists, onLocal, onPick: () => {}, onCopy: () => {}, onManual: () => {} }).flatMap((e) => ('label' in e ? [e.label] : []));
  const HOW_TO = ['Local models', 'LM Studio', 'Ollama', 'llama.cpp', 'How to set one up'];

  it('says how to start a local server after the other models, when none has a model', () => {
    const lists = [
      { provider: provider('gemini', true), models: [{ id: 'flash' }] },
      { provider: provider('ollama', false), models: [] },
    ];
    expect(labels(lists)).toEqual(['gemini', 'flash', ...HOW_TO]);
    expect(labels([])).toEqual(HOW_TO);
  });

  it('leaves that out once one runs, also when the session is on it', () => {
    expect(labels([{ provider: provider('ollama', false), models: [{ id: 'qwen' }] }])).toEqual(['ollama', 'qwen']);
    expect(labels([], true)).toEqual([]);
  });
});
