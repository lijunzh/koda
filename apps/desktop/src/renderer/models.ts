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
