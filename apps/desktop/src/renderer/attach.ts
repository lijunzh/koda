// What a prompt with attachments sends, and the `@` it can mention files
// with: Claude Code's desktop app attaches with the "+" button, a drop or a
// paste, and `@` puts a file's path in the text. Koda's server reads each on
// this computer under the Read tool's rules (an image or a PDF goes to the
// model as one, a text file as Read returns it, a folder as its listing).
import type { UserInput } from '../protocol/types.gen';
import type { Attachment, FoundFile } from './bridge';

export type { Attachment, FoundFile };

/** A file `@` put in the text, sent while its `@path` is still there. */
export interface Mentioned {
  /** What `@` wrote: the path below the session's folder. */
  relative: string;
  /** Where it is, absolute. */
  path: string;
}

/** How `@` writes a path: quoted when it has a space, as the TUI reads it. */
export function mentionText(relative: string): string {
  return /\s/.test(relative) && !relative.includes('"') ? `@"${relative}"` : `@${relative}`;
}

/** Whether `@relative` is still in `text`, not as part of a longer path. */
function stillMentioned(text: string, relative: string): boolean {
  const token = mentionText(relative);
  let at = text.indexOf(token);
  while (at !== -1) {
    const before = at === 0 ? ' ' : text[at - 1];
    // A `.` ends a sentence, unless more of a path follows (`a.rs.bak`).
    const rest = text.slice(at + token.length);
    if (/\s|\(/.test(before) && !/^([\w/-]|\.[\w])/.test(rest)) return true;
    at = text.indexOf(token, at + 1);
  }
  return false;
}

/**
 * The input parts for `text` and its attachments: the text first, then each
 * file `@` mentioned that the text still names, then the attached files in
 * the order they were added. An image goes as `localImage`, anything else
 * as a `mention`, which the server reads and puts after the text. `typed`
 * says that the user wrote the text: in Auto, Koda opens a web address in it
 * without asking.
 */
export function inputFor(text: string, attachments: readonly Attachment[], mentions: readonly Mentioned[]): UserInput[] {
  const input: UserInput[] = [];
  if (text) input.push({ type: 'text', text, typed: true });
  const seen = new Set<string>();
  for (const mention of mentions) {
    if (seen.has(mention.path) || !stillMentioned(text, mention.relative)) continue;
    seen.add(mention.path);
    input.push({ type: 'mention', name: mention.relative, path: mention.path });
  }
  for (const attachment of attachments) {
    if (seen.has(attachment.path)) continue;
    seen.add(attachment.path);
    input.push(
      attachment.kind === 'image'
        ? { type: 'localImage', path: attachment.path }
        : { type: 'mention', name: attachment.name, path: attachment.path },
    );
  }
  return input;
}

/** The `@` word the cursor is in, if any: where it starts and what follows the `@`. */
export function atQuery(text: string, cursor: number): { start: number; query: string } | null {
  let start = cursor;
  while (start > 0 && !/\s/.test(text[start - 1])) start -= 1;
  const word = text.slice(start, cursor);
  if (!word.startsWith('@') || word.startsWith('@"')) return null;
  return { start, query: word.slice(1) };
}

/** `text` with the `@` word from `start` to `cursor` replaced by the file's path and a space. */
export function withMention(text: string, start: number, cursor: number, relative: string): { text: string; cursor: number } {
  const inserted = `${mentionText(relative)} `;
  const after = text.slice(cursor).replace(/^\S*/, '');
  const next = text.slice(0, start) + inserted + after.replace(/^ /, '');
  return { text: next, cursor: start + inserted.length };
}

/** The image types a paste may attach. */
export const PASTE_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp'];
