// Which prompts the model is told were dictated: those that still hold words
// that were, however much was typed around them. The mark goes with the text
// part, and Koda's server adds the note for the model
// (`koda-core/src/context_notes.rs`).
import type { UserInput } from '../protocol/types.gen';

/** So many words in a row are the dictated ones; fewer are, if nothing more was said. */
const IN_A_ROW = 3;

const wordsOf = (text: string) => text.toLowerCase().match(/[\p{L}\p{N}]+/gu) ?? [];

/** Whether `text` still holds some of what was dictated into its box, `said` each time. */
export function holdsDictated(text: string, said: readonly string[]): boolean {
  const all = ` ${wordsOf(text).join(' ')} `;
  return said.some((one) => {
    const words = wordsOf(one);
    const run = Math.min(IN_A_ROW, words.length);
    return run > 0 && words.some((_, at) => at + run <= words.length && all.includes(` ${words.slice(at, at + run).join(' ')} `));
  });
}

/** `parts` of a prompt from a box that `said` was dictated into, with their mark. */
export const marked = (parts: UserInput[], said: readonly string[]): UserInput[] =>
  parts.map((part) => (part.type === 'text' && holdsDictated(part.text, said) ? { ...part, dictated: true } : part));

/** What was dictated of a prompt with these `parts`, for the box it goes back in. */
export const dictatedIn = (parts: readonly UserInput[]): string[] => parts.flatMap((part) => (part.type === 'text' && part.dictated ? [part.text] : []));
