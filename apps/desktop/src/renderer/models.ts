// What the model menu calls things, as Claude Code's desktop app does: a
// Claude model by its name ("Opus 5.6"), an effort by a word. What is sent
// and saved stays the alias or id, and the level's own name.
import type { Model } from '../protocol/types.gen';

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
