// Search in the Changes pane: every place the text occurs in the shown
// lines, file by file and line by line, as a browser's find counts them,
// ignoring case. Hunk rows ("12 unmodified lines") aren't searched.
import type { DiffFile } from './diffs';

/** One occurrence: the file, the line's index in it, and where in the line it starts. */
export interface Match {
  path: string;
  line: number;
  start: number;
}

/** Every occurrence of `query` in `files`, in the order they show. */
export function findMatches(files: readonly DiffFile[], query: string): Match[] {
  const needle = query.toLowerCase();
  if (!needle) return [];
  const found: Match[] = [];
  for (const file of files) {
    file.lines.forEach((line, i) => {
      if (line.kind === 'hunk') return;
      const hay = line.text.toLowerCase();
      for (let at = hay.indexOf(needle); at >= 0; at = hay.indexOf(needle, at + needle.length)) {
        found.push({ path: file.path, line: i, start: at });
      }
    });
  }
  return found;
}

/** A line cut where `query` occurs, each piece marked as a match or not, with where it starts. */
export function pieces(text: string, query: string): Array<{ text: string; match: boolean; start: number }> {
  const needle = query.toLowerCase();
  if (!needle) return [{ text, match: false, start: 0 }];
  const hay = text.toLowerCase();
  const out: Array<{ text: string; match: boolean; start: number }> = [];
  let from = 0;
  for (let at = hay.indexOf(needle); at >= 0; at = hay.indexOf(needle, at + needle.length)) {
    if (at > from) out.push({ text: text.slice(from, at), match: false, start: from });
    out.push({ text: text.slice(at, at + needle.length), match: true, start: at });
    from = at + needle.length;
  }
  if (from < text.length || !out.length) out.push({ text: text.slice(from), match: false, start: from });
  return out;
}
