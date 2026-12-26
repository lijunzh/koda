// Pasted text in a prompt that came from the terminal, which marks each large
// paste. A rewound prompt brings the marks into the box here. The same reading
// as `koda-protocol/src/pasted.rs`, which the server goes by.

const START = '<reference type="pasted" chars="';
const END = '</reference>';
const MAX_CHARS = 40_000;

/** How long the mark at the start of `rest` is, by the length it gives, in characters; null if that doesn't fit. */
function measured(rest: string): number | null {
  const open = rest.indexOf('">\n');
  if (open < 0) return null;
  const given = rest.slice(START.length, open);
  if (!/^\+?\d+$/.test(given)) return null;
  const chars = Number(given);
  let end = open + 3;
  for (let n = Math.min(chars, MAX_CHARS); n > 0; n--) {
    if (end >= rest.length) return null;
    end += rest.codePointAt(end)! > 0xffff ? 2 : 1;
  }
  const note = chars > MAX_CHARS ? `\n\n[truncated: ${chars} chars in all]\n${END}` : `\n${END}`;
  return rest.startsWith(note, end) ? end + note.length : null;
}

/** Where the first mark in `text` between `from` and `to`, on one line, starts; -1 without one. */
export function pasteStart(text: string, from: number, to: number): number {
  const at = text.slice(from, to).indexOf(START);
  return at < 0 ? -1 : from + at;
}

/**
 * Where the marked paste that starts at `start` ends, its mark included. Where
 * the mark's length doesn't fit, all up to the last mark's end counts as
 * pasted; null without one.
 */
export function pasteEnd(text: string, start: number): number | null {
  const rest = text.slice(start);
  const length = measured(rest);
  if (length !== null) return start + length;
  const last = rest.lastIndexOf(END);
  return last < 0 ? null : start + last + END.length;
}
