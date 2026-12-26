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

/**
 * Where the marked pastes in `text` are, their marks included. Where a mark's
 * length doesn't fit, all up to the last mark's end counts as pasted, or all
 * of it without one.
 */
export function pastesIn(text: string): Array<{ start: number; end: number }> {
  const found: Array<{ start: number; end: number }> = [];
  for (let start = text.indexOf(START); start >= 0; ) {
    const rest = text.slice(start);
    const last = rest.lastIndexOf(END);
    const end = start + (measured(rest) ?? (last < 0 ? rest.length : last + END.length));
    found.push({ start, end });
    start = text.indexOf(START, end);
  }
  return found;
}
