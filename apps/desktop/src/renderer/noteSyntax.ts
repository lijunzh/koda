// Obsidian's marks that Markdown doesn't have, for the parser: `==words==`
// are highlighted, and what stands between `%%` and `%%` is a comment for
// who writes the note. They are found as Obsidian's own renderer finds them
// (1.16, run on 2026-12-27), and code keeps them as written, as do formulas,
// where `%%` is a comment of LaTeX's, and `[[links]]`. The parser is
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
  now(): { line: number; offset: number };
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
const DOLLAR = 36;
const BANG = 33;
const [OPEN, CLOSE] = [91, 93];
const lineEnd = (code: Code) => code !== null && code < -2;
/** A space of any kind, a line's end or the text's. */
const blank = (code: Code) => code === null || code < 0 || /\s/.test(String.fromCharCode(code));

/** Up to where in a text no `==` ends a highlight, once one was looked for in vain: those between aren't looked for again. */
const unmarked = new WeakMap<Context, number>();

/** `==words==`, with no space inside its ends; a mark in it is read as in any text. */
const highlight: Construct = {
  name: 'noteMark',
  tokenize(effects, ok, nok) {
    // eslint-disable-next-line @typescript-eslint/no-this-alias
    const text = this;
    let before: Code = null;
    let piece: Piece | undefined;
    /** How many `[` in it wait for their `]`. */
    let open = 0;
    /** Whether the last was a `]` without one. */
    let closed = false;
    const start: State = (code) => {
      if (text.now().offset < (unmarked.get(text) ?? 0)) return nok(code);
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
        unmarked.set(text, Infinity);
        return nok(code);
      }
      if (code === EQUALS && !blank(before)) return effects.check(sign, end, one)(code);
      // It began in a link's words, which ended here: the link is one.
      if (closed && (code === 40 || code === OPEN)) {
        unmarked.set(text, text.now().offset);
        return nok(code);
      }
      closed = code === CLOSE && !open;
      if (code === OPEN) open++;
      if (code === CLOSE && open) open--;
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

/**
 * A note's lines, for what the parser can't see from where it is: whether a
 * comment or a formula that begins has an end below. One that is looked for in
 * vain would have taken the lists and quotes on the way for its own.
 */
export class NoteLines {
  private lines: string[];
  private lastComment = 0;
  /** The lines that can end a formula: by their numbers, how many `$` they end in. */
  private formulaEnds: Array<[line: number, signs: number]> = [];
  private lastFormula = new Map<number, number>();

  constructor(text: string) {
    this.lines = text.split(/\r\n?|\n/);
    for (const [i, line] of this.lines.entries()) {
      if (line.includes('%%')) this.lastComment = i + 1;
      const end = line.includes('$$') ? /^[^$]*(\${2,})\s*$/.exec(line) : null;
      if (end) this.formulaEnds.push([i + 1, end[1].length]);
    }
  }

  /** Whether a `%%` stands below `line`. */
  commentEnds(line: number): boolean {
    return line < this.lastComment;
  }

  /** Whether a line below `line` can end a formula that began with so many `$`. */
  formulaEndsBelow(line: number, signs: number): boolean {
    let last = this.lastFormula.get(signs);
    if (last === undefined) {
      last = 0;
      for (const [at, count] of this.formulaEnds) if (count >= signs) last = at;
      this.lastFormula.set(signs, last);
    }
    return line < last;
  }

  /**
   * Whether `line`, which isn't indented as the list item around it is, still
   * belongs to what began in the line `from` of it: as in Obsidian, until an
   * empty line, a heading, a rule or a block of code. In a quote none does.
   */
  goesOn(from: number, line: number): boolean {
    const [first, before, now] = [this.lines[from - 1], this.lines[line - 2], this.lines[line - 1]];
    return !/^[^$%]*>/.test(first) && Boolean(before?.trim()) && !/^ {0,3}(?:#{1,6}(?:\s|$)|```|~~~|([-*_])(?:[ \t]*\1){2,}[ \t]*$)/.test(now);
  }
}

/** The next line, unless the quote or list item that the line `from` is in has ended. */
const nextLine = (note: () => NoteLines, from: number): Construct => ({
  partial: true,
  tokenize(effects, ok, nok) {
    return (code) => {
      if (!lineEnd(code)) return nok(code);
      effects.enter('lineEnding');
      effects.consume(code);
      effects.exit('lineEnding');
      return (after) => {
        const { line } = this.now();
        return this.parser.lazy[line] && !note().goesOn(from, line) ? nok(after) : ok(after);
      };
    };
  },
});

/**
 * Lines from one that begins with `%%` to the next `%%`, or to the end of the
 * list item or quote. With none below it is no comment: Obsidian then leaves
 * out the rest of the note, and what went wrong with it.
 */
const commentBlock = (note: () => NoteLines): Construct => ({
  name: 'noteCommentBlock',
  concrete: true,
  tokenize(effects, ok, nok) {
    const { interrupt } = this;
    const from = this.now().line;
    const below = nextLine(note, from);
    const second: State = (code) => {
      if (code !== PERCENT) return nok(code);
      effects.consume(code);
      return first;
    };
    // With another `%` in its first line it is one in the line, or none.
    const first: State = (code) => {
      if (code === PERCENT) return nok(code);
      if (code === null || lineEnd(code)) {
        if (!note().commentEnds(from)) return nok(code);
        return interrupt ? ok(code) : ends(code);
      }
      effects.consume(code);
      return first;
    };
    const ends: State = (code) => {
      effects.exit('noteCommentLine');
      return next(code);
    };
    const next: State = (code) => effects.check(below, begins, done)(code);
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
      if (!blank(code)) {
        effects.enter('noteCommentAfter', { contentType: 'text' });
        return rest(code);
      }
      effects.enter('noteCommentSpace');
      return space(code);
    };
    const space: State = (code) => {
      if (code !== null && !lineEnd(code) && blank(code)) {
        effects.consume(code);
        return space;
      }
      effects.exit('noteCommentSpace');
      return after(code);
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
});

/** `[[words]]` or `![[words]]` as one piece of text, whatever signs the name has; `remarkNote` makes it a link. */
const link: Construct = {
  name: 'noteText',
  tokenize(effects, ok, nok) {
    let size = 0;
    const second: State = (code) => {
      if (code !== OPEN) return nok(code);
      effects.consume(code);
      return words;
    };
    const words: State = (code) => {
      if (code === CLOSE && size) {
        effects.consume(code);
        return last;
      }
      if (code === null || lineEnd(code) || code === OPEN || code === CLOSE) return nok(code);
      size++;
      effects.consume(code);
      return words;
    };
    const last: State = (code) => {
      if (code !== CLOSE) return nok(code);
      effects.consume(code);
      effects.exit('noteText');
      return after;
    };
    // `[[words]](address)` is Markdown's link, with brackets in its words.
    const after: State = (code) => (code === 40 ? nok(code) : ok(code));
    const start: State = (code) => {
      if (code !== OPEN) return nok(code);
      effects.consume(code);
      return second;
    };
    return (code) => {
      effects.enter('noteText');
      if (code !== BANG) return start(code);
      effects.consume(code);
      return start;
    };
  },
};

/** A formula in a line is looked for this far: a page of prices has a `$` at every step. */
const MAX_FORMULA = 500;

/** Whether the last two characters were one of the marks, told each in turn. */
function marks(): (code: Code) => boolean {
  let before: Code = null;
  let found = false;
  return (code) => {
    if (code === before && (code === EQUALS || code === PERCENT)) found = true;
    before = code;
    return found;
  };
}

/**
 * `$formula$` or `$$formula$$` in a line, when one of the marks is in it: it
 * stays as written, as formulas do here. Any other is left to the parser, so
 * that prices are nothing special.
 */
const formula: Construct = {
  name: 'noteText',
  tokenize(effects, ok, nok) {
    const marked = marks();
    let signs = 0;
    let ending = 0;
    let size = 0;
    let before: Code = null;
    let has = false;
    const opens: State = (code) => {
      if (code === DOLLAR && signs < 2) {
        signs++;
        effects.consume(code);
        return opens;
      }
      return (signs < 2 && blank(code)) || code === DOLLAR ? nok(code) : words(code);
    };
    const words: State = (code) => {
      if (code === null || lineEnd(code) || ++size > MAX_FORMULA) return nok(code);
      if (code === DOLLAR && (signs === 2 || !blank(before))) {
        ending = 0;
        return ends(code);
      }
      has = marked(code);
      before = code;
      effects.consume(code);
      return words;
    };
    const ends: State = (code) => {
      if (code === DOLLAR && ending < signs) {
        ending++;
        effects.consume(code);
        return ends;
      }
      if (ending < signs) {
        before = DOLLAR;
        return words(code);
      }
      // A price behind it: `$5 to $10`.
      if (!has || (code !== null && code >= 48 && code <= 57)) return nok(code);
      effects.exit('noteText');
      return ok(code);
    };
    return (code) => {
      effects.enter('noteText');
      return opens(code);
    };
  },
};

/**
 * A formula of several lines, by Obsidian's rule: from a line that begins with
 * `$$` and has no other `$`, to the next that ends in as many and has no
 * other, or to the end of the list item or quote. With no such line below, or
 * alone in those, it is none: a `$$` can also be how dear a place is, and
 * Obsidian then shows the rest of the note as one formula. The lines stay as
 * written, whatever they look like.
 */
const formulaBlock = (note: () => NoteLines): Construct => ({
  name: 'noteFormula',
  concrete: true,
  tokenize(effects, ok, nok) {
    const { interrupt } = this;
    const from = this.now().line;
    const below = nextLine(note, from);
    let signs = 0;
    /** The `$` of this line so far, and whether one is followed by more than spaces. */
    let ending = 0;
    let other = false;
    let before: Code = null;
    /** Whether more than empty lines came after the first. */
    let more = false;
    const opens: State = (code) => {
      if (code !== DOLLAR) return signs < 2 ? nok(code) : first(code);
      signs++;
      effects.consume(code);
      return opens;
    };
    const first: State = (code) => {
      if (code === null || code === DOLLAR) return nok(code);
      if (lineEnd(code)) {
        if (!note().formulaEndsBelow(from, signs)) return nok(code);
        if (interrupt) return ok(code);
        effects.exit('noteFormulaLine');
        return next(code);
      }
      effects.consume(code);
      return first;
    };
    const next: State = (code) => effects.check(below, begins, more ? done : nok)(code);
    const begins: State = (code) => {
      effects.enter('lineEnding');
      effects.consume(code);
      effects.exit('lineEnding');
      return line;
    };
    const line: State = (code) => {
      ending = 0;
      other = false;
      if (code === null || lineEnd(code)) return next(code);
      effects.enter('noteFormulaLine');
      return words(code);
    };
    const words: State = (code) => {
      if (code === null || lineEnd(code)) {
        effects.exit('noteFormulaLine');
        return ending >= signs && !other ? done(code) : next(code);
      }
      if (!blank(code)) more = true;
      if (ending && (code === DOLLAR ? before !== DOLLAR : !blank(code))) other = true;
      if (code === DOLLAR) ending++;
      before = code;
      effects.consume(code);
      return words;
    };
    const done: State = (code) => {
      effects.exit('noteFormula');
      return ok(code);
    };
    return (code) => {
      effects.enter('noteFormula');
      effects.enter('noteFormulaLine');
      return opens(code);
    };
  },
});

/** For micromark: Obsidian's marks, and what keeps them as written, by where each can begin; `note` is the one being parsed. */
export const noteSyntax = (note: () => NoteLines) => ({
  flow: { [PERCENT]: commentBlock(note), [DOLLAR]: formulaBlock(note) },
  text: { [EQUALS]: highlight, [PERCENT]: comment, [DOLLAR]: formula, [OPEN]: link, [BANG]: link },
});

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
  this.enter({ type: 'noteComment', children: [] }, token);
}
function enterText(this: Building, token: Token) {
  this.enter({ type: 'text', value: '' }, token);
}
function exits(this: Building, token: Token) {
  this.exit(token);
}

/** For the parsed tree: a highlight is a `noteMark`; a comment a `noteComment`, with what stands behind it on its last line in it; a `noteFormula` holds its lines as they are. */
export const noteTree = {
  canContainEols: ['noteMark'],
  enter: {
    noteMark(this: Building, token: Token) {
      this.enter({ type: 'noteMark', children: [] }, token);
    },
    noteComment: enterComment,
    noteCommentBlock: enterComment,
    noteText: enterText,
    noteFormula(this: Building, token: Token) {
      this.enter({ type: 'noteFormula', children: [{ type: 'text', value: '' }] }, token);
    },
  },
  exit: {
    noteMark: exits,
    noteComment: exits,
    noteCommentBlock: exits,
    noteText(this: Building, token: Token) {
      // A table's cell has its bars behind a backslash.
      (this.stack.at(-1) as { value: string }).value = this.sliceSerialize(token).replaceAll('\\|', '|').replaceAll('&amp;', '&');
      this.exit(token);
    },
    noteFormulaLine(this: Building, token: Token) {
      const [text] = (this.stack.at(-1) as { children: Array<{ value: string }> }).children;
      text.value += `${text.value && '\n'}${this.sliceSerialize(token)}`;
    },
    noteFormula: exits,
  },
};
