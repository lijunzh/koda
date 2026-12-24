// What the model menu calls things, as Claude Code's desktop app does: a
// Claude model by its name ("Opus 5.6"), an effort by a word. What is sent
// and saved stays the alias or id, and the level's own name.
import type { Model, ModelProviderSummary } from '../protocol/types.gen';
import type { Entry } from './Menu';

/** A model's name in the menu: the provider's, without the "Claude" every one would start with; else its alias or id. */
export function modelName(model: Model): string {
  return model.displayName?.replace(/^Claude /, '') ?? model.alias ?? model.id;
}

const EFFORTS: Record<string, string> = { low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra', max: 'Max' };

/** An effort level in words; one the app doesn't know, as it is. */
export function effortName(level: string): string {
  return EFFORTS[level] ?? level;
}

/**
 * The menu's models for one that runs `model` (an id, or on the new-session
 * screen perhaps an alias), and which of them that is. A session keeps the
 * model it started on, so once its alias has moved to a newer one it goes last
 * under its own id, with the newer one's effort levels; last, so the others
 * keep their number keys. One the provider doesn't list at all leads.
 */
export function menuModels(listed: Model[], model: string, alias?: string | null): { choices: Model[]; current?: Model } {
  const current = listed.find((m) => m.id === model) ?? listed.find((m) => m.alias === model);
  if (current || !model) return { choices: listed, current };
  const newer = listed.find((m) => alias && m.alias === alias);
  if (!newer) {
    const running: Model = { id: model };
    return { choices: [running, ...listed], current: running };
  }
  const running: Model = { id: model, supportedReasoningEfforts: newer.supportedReasoningEfforts };
  return { choices: [...listed, running], current: running };
}

/** The commands that start a local model server, for one who has none running. */
const LOCAL_SERVERS = [
  { id: 'lm-studio', name: 'LM Studio', command: 'lms server start' },
  { id: 'ollama', name: 'Ollama', command: 'ollama serve' },
  { id: 'llama-cpp', name: 'llama.cpp', command: 'llama serve' },
];
export const LOCAL_MODELS_PAGE = 'https://lijunzh.github.io/koda/local-models.html';

interface OtherModels {
  /** The other providers that can be used, each with what it lists. */
  lists: { provider: ModelProviderSummary; models: Model[] }[];
  /** Whether the session's own provider is a local server that answers. */
  onLocal: boolean;
  onPick(provider: string, model: string): void;
  onCopy(command: string): void;
  onManual(): void;
}

/**
 * The entries under "More models": the models of each other provider, and,
 * when no local server has any, how to start one.
 */
export function otherModels({ lists, onLocal, onPick, onCopy, onManual }: OtherModels): Entry[] {
  const listed = lists.filter((l) => l.models.length);
  const entries = listed.flatMap(({ provider, models }): Entry[] => [
    { type: 'heading', label: provider.name },
    ...models.map(
      (m): Entry => ({
        type: 'item',
        id: `${provider.id}/${m.alias ?? m.id}`,
        label: modelName(m),
        detail: m.alias && !m.displayName ? m.id : undefined,
        onPick: () => onPick(provider.id, m.alias ?? m.id),
      }),
    ),
  ]);
  // A provider without a key is a server the user runs.
  if (onLocal || listed.some((l) => !l.provider.requiresApiKey)) return entries;
  return [
    ...entries,
    { type: 'heading', label: 'Local models' },
    { type: 'note', text: 'No local server with a model is running. Pick one to copy the command that starts it, then open this menu again.' },
    ...LOCAL_SERVERS.map(
      ({ id, name, command }): Entry => ({
        type: 'item',
        id: `start-${id}`,
        label: name,
        description: command,
        onPick: () => onCopy(command),
      }),
    ),
    { type: 'item', id: 'local-models-page', label: 'How to set one up', onPick: onManual },
  ];
}
