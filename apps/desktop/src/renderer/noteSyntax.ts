// Obsidian's marks that Markdown doesn't have, for the parser: `==words==`
// are highlighted, and what stands between `%%` and `%%` is a comment for
// who writes the note. They are found as Obsidian's own renderer finds them
// (1.16, run on 2026-12-27), and code keeps them as written. The parser is
// remark's, micromark: a mark is a small state machine that takes one
// character at a time and says whether they are one.

/** A character; null at the text's end, and negative for a line's end or a tab. */
type Code = number | null;
type State = (code: Code) => State | undefined;
/** A line of text that is parsed in turn, with the next one of the same. */
interface Piece {
  next?: Piece;
}
interface Effects {
  enter(type: string, fields?: { contentType: 'text'; previous?: Piece }): Piece;
  exit(type: string): void;
  consume(code: Code): void;
  check(construct: Construct, ok: State, nok: State): State;
}
interface Context {
  /** Whether it is only asked if a paragraph ends here. */
  interrupt?: boolean;
  now(): { line: number };
  parser: { lazy: Record<number, boolean | undefined> };
}
interface Construct {
  name?: string;
  /** Lines in it don't begin lists and quotes. */
  concrete?: boolean;
  partial?: boolean;
  tokenize(this: Context, effects: Effects, ok: State, nok: State): State;
}

const EQUALS = 61;
const PERCENT = 37;
const lineEnd = (code: Code) => code !== null && code < -2;
/** A space of any kind, a line's end or the text's. */
const blank = (code: Code) => code === null || code < 0 || /\s/.test(String.fromCharCode(code));

/** The texts in which no `==` ends a highlight from some place on: each further one isn't looked for to the end again. */
const unmarked = new WeakSet<Context>();

/** `==words==`, with no space inside its ends; a mark in it is read as in any text. */
const highlight: Construct = {
  name: 'noteMark',
  tokenize(effects, ok, nok) {
    // eslint-disable-next-line @typescript-eslint/no-this-alias
    const text = this;
    let before: Code = null;
    let piece: Piece | undefined;
    const start: State = (code) => {
      if (unmarked.has(text)) return nok(code);
      effects.enter('noteMark');
      effects.enter('noteMarkSign');
      effects.consume(code);
      return second;
    };
    const second: State = (code) => {
      if (code !== EQUALS) return nok(code);
      effects.consume(code);
      effects.exit('noteMarkSign');
      return first;
    };
    const first: State = (code) => {
      if (blank(code) || code === EQUALS) return nok(code);
      return line(code);
    };
    // A piece for each line, as the parser has a paragraph's.
    const line: State = (code) => {
      const next = effects.enter('noteMarkText', { contentType: 'text', previous: piece });
      if (piece) piece.next = next;
      piece = next;
      return words(code);
    };
    const words: State = (code) => {
      if (code === null) {
        unmarked.add(text);
        return nok(code);
      }
      if (code === EQUALS && !blank(before)) return effects.check(sign, end, one)(code);
      return one(code);
    };
    const one: State = (code) => {
      before = code;
      effects.consume(code);
      if (!lineEnd(code)) return words;
      effects.exit('noteMarkText');
      return line;
    };
    const end: State = (code) => {
      effects.exit('noteMarkText');
      effects.enter('noteMarkSign');
      effects.consume(code);
      return last;
    };
    const last: State = (code) => {
      effects.consume(code);
      effects.exit('noteMarkSign');
      effects.exit('noteMark');
      return ok;
    };
    return start;
  },
};
/** The `==` that ends one. */
const sign: Construct = {
  partial: true,
  tokenize(effects, ok, nok) {
    const second: State = (code) => {
      if (code !== EQUALS) return nok(code);
      effects.consume(code);
      effects.exit('noteMarkSign');
      return ok;
    };
    return (code) => {
      effects.enter('noteMarkSign');
      effects.consume(code);
      return second;
    };
  },
};

/** `%%words%%` in a line. */
const comment: Construct = {
  name: 'noteComment',
  tokenize(effects, ok, nok) {
    const second: State = (code) => {
      if (code !== PERCENT) return nok(code);
      effects.consume(code);
      return words;
    };
    const words: State = (code) => {
      if (code === null || lineEnd(code)) return nok(code);
      effects.consume(code);
      return code === PERCENT ? last : words;
    };
    const last: State = (code) => {
      if (code !== PERCENT) return words(code);
      effects.consume(code);
      effects.exit('noteComment');
      return ok;
    };
    return (code) => {
      effects.enter('noteComment');
      effects.consume(code);
      return second;
    };
  },
};

/** The next line, unless the quote or list around it has ended. */
const nextLine: Construct = {
  partial: true,
  tokenize(effects, ok, nok) {
    return (code) => {
      if (!lineEnd(code)) return nok(code);
      effects.enter('lineEnding');
      effects.consume(code);
      effects.exit('lineEnding');
      return (after) => (this.parser.lazy[this.now().line] ? nok(after) : ok(after));
    };
  },
};

/** Lines from one that begins with `%%` to the next `%%`, or to the note's end without one. */
const commentBlock: Construct = {
  name: 'noteCommentBlock',
  concrete: true,
  tokenize(effects, ok, nok) {
    const { interrupt } = this;
    const second: State = (code) => {
      if (code !== PERCENT) return nok(code);
      effects.consume(code);
      return first;
    };
    // With another `%` in its first line it is one in the line, or none.
    const first: State = (code) => {
      if (code === PERCENT) return nok(code);
      if (code === null || lineEnd(code)) return interrupt ? ok(code) : ends(code);
      effects.consume(code);
      return first;
    };
    const ends: State = (code) => {
      effects.exit('noteCommentLine');
      return next(code);
    };
    const next: State = (code) => effects.check(nextLine, begins, done)(code);
    const begins: State = (code) => {
      effects.enter('lineEnding');
      effects.consume(code);
      effects.exit('lineEnding');
      return line;
    };
    const line: State = (code) => {
      if (code === null || lineEnd(code)) return next(code);
      effects.enter('noteCommentLine');
      return words(code);
    };
    const words: State = (code) => {
      if (code === null || lineEnd(code)) return ends(code);
      effects.consume(code);
      return code === PERCENT ? last : words;
    };
    const last: State = (code) => {
      if (code !== PERCENT) return words(code);
      effects.consume(code);
      effects.exit('noteCommentLine');
      return after;
    };
    const after: State = (code) => {
      if (code === null || lineEnd(code)) return done(code);
      effects.enter('noteCommentAfter');
      return rest(code);
    };
    const rest: State = (code) => {
      if (code !== null && !lineEnd(code)) {
        effects.consume(code);
        return rest;
      }
      effects.exit('noteCommentAfter');
      return done(code);
    };
    const done: State = (code) => {
      effects.exit('noteCommentBlock');
      return ok(code);
    };
    return (code) => {
      effects.enter('noteCommentBlock');
      effects.enter('noteCommentLine');
      effects.consume(code);
      return second;
    };
  },
};

/** For micromark: where each of them can begin. */
export const noteSyntax = {
  flow: { [PERCENT]: commentBlock },
  text: { [EQUALS]: highlight, [PERCENT]: comment },
};

interface Token {
  type: string;
}
interface Building {
  stack: unknown[];
  enter(node: { type: string; children?: unknown[]; value?: string }, token: Token): void;
  exit(token: Token): void;
  sliceSerialize(token: Token): string;
}
function enterComment(this: Building, token: Token) {
  this.enter({ type: 'noteComment', value: '' }, token);
}
function exits(this: Building, token: Token) {
  this.exit(token);
}

/** For the parsed tree: a highlight is a `noteMark`; a comment a `noteComment`, with what stands behind it on its last line. */
export const noteTree = {
  canContainEols: ['noteMark'],
  enter: {
    noteMark(this: Building, token: Token) {
      this.enter({ type: 'noteMark', children: [] }, token);
    },
    noteComment: enterComment,
    noteCommentBlock: enterComment,
  },
  exit: {
    noteMark: exits,
    noteComment: exits,
    noteCommentBlock: exits,
    noteCommentAfter(this: Building, token: Token) {
      (this.stack.at(-1) as { value: string }).value = this.sliceSerialize(token);
    },
  },
};
