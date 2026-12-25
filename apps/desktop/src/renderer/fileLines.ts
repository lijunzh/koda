// Where a file's lines went after the file changed, as a diff of the two
// texts tells it: a comment on lines (`comments.ts`) names the ones they are
// when it is sent, though Koda edited the file while the comment waited.

/** First and last line, counted from 1. */
export type LineRange = readonly [number, number];

/** The most the changed parts may multiply to, in lines, for the diff: some 2,000 lines against 2,000. */
const DIFF_CELLS = 4_000_000;

/** With fewer characters than this ("}", "return;"), lines are found only beside a line that was beside them. */
const TELLING = 12;

/**
 * The lines of `now` that `lines` of `before` are, or null when they
 * changed, went, or can't be told from others: better none than a wrong one.
 */
export function followLines(before: string, now: string, [from, to]: LineRange): LineRange | null {
  if (before === now) return [from, to];
  const a = before.split('\n');
  const b = now.split('\n');
  // Most edits leave the file as it was above them and below.
  let top = 0;
  while (top < a.length && top < b.length && a[top] === b[top]) top++;
  let foot = 0;
  while (foot < a.length - top && foot < b.length - top && a[a.length - 1 - foot] === b[b.length - 1 - foot]) foot++;
  const middle = from <= a.length - foot && to > top ? pairs(a.slice(top, a.length - foot), b.slice(top, b.length - foot)) : [];
  if (!middle) return null;
  /** Where line `n` of `before` is, from 1; 0 for one that isn't. */
  const at = (n: number): number => {
    if (n < 1 || n > a.length) return 0;
    if (n <= top) return n;
    if (n > a.length - foot) return n + b.length - a.length;
    const pair = middle[n - 1 - top];
    return pair === undefined ? 0 : pair + 1 + top;
  };
  const first = at(from);
  if (!first) return null;
  for (let n = from; n <= to; n++) if (at(n) !== first + n - from) return null;
  const last = first + to - from;
  const beside = (from > 1 && at(from - 1) === first - 1) || (to < a.length && a[to] !== '' && at(to + 1) === last + 1);
  const telling = a.slice(from - 1, to).join('').replace(/\s/g, '').length >= TELLING;
  return beside || telling ? [first, last] : null;
}

/** For each line of `a`, its line in `b` by their longest common run of lines; null when they are too long to compare. */
function pairs(a: string[], b: string[]): Array<number | undefined> | null {
  if ((a.length + 1) * (b.length + 1) > DIFF_CELLS) return null;
  const width = b.length + 1;
  const common = new Uint32Array((a.length + 1) * width);
  for (let i = a.length - 1; i >= 0; i--) {
    for (let j = b.length - 1; j >= 0; j--) {
      common[i * width + j] =
        a[i] === b[j] ? common[(i + 1) * width + j + 1] + 1 : Math.max(common[(i + 1) * width + j], common[i * width + j + 1]);
    }
  }
  const out: Array<number | undefined> = [];
  for (let i = 0, j = 0; i < a.length && j < b.length; ) {
    if (a[i] === b[j]) out[i++] = j++;
    else if (common[(i + 1) * width + j] >= common[i * width + j + 1]) i++;
    else j++;
  }
  return out;
}
