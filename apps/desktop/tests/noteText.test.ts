// What Obsidian adds to Markdown, in the Files pane's Preview: properties,
// links between notes and callouts.
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { describe, expect, it } from 'vitest';
import { belowRoot, besideNote, findNote, headingKey, noteParts, remarkNote, sizedWords, splitAddress } from '../src/renderer/noteText';

/** `text` as the page's HTML, the note's own elements by their names. */
const html = (text: string, vault: 'breaks' | 'joined' | undefined = 'joined') =>
  renderToStaticMarkup(createElement(ReactMarkdown, { remarkPlugins: [remarkGfm, [remarkNote, { vault }]] as never[] }, text)).replace(/\n/g, '');

describe("a note's properties", () => {
  it('are the block at the top, and only there', () => {
    const cases: Array<[string, ReturnType<typeof noteParts>]> = [
      ['---\nstatus: active\ndue: 2027-03-14\n---\n\nText\n', { properties: [['status', 'active'], ['due', '2027-03-14']], body: '\nText\n' }],
      ['---\ntags:\n  - a\n  - "b c"\nalso: [x, y]\nup: "[[Home]]"\nempty:\n---\nText', { properties: [['tags', 'a, b c'], ['also', 'x, y'], ['up', '[[Home]]'], ['empty', '']], body: 'Text' }],
      ['---\r\na: 1\r\n---\r\nText', { properties: [['a', '1']], body: 'Text' }],
      ['---\n---\nText', { properties: [], body: 'Text' }],
      // A rule, text and another rule; a block that never ends; one further down.
      ['---\nJust text here\n\n---\nMore', { properties: [], body: '---\nJust text here\n\n---\nMore' }],
      ['---\na: 1\n', { properties: [], body: '---\na: 1\n' }],
      ['Text\n\n---\na: 1\n---\n', { properties: [], body: 'Text\n\n---\na: 1\n---\n' }],
    ];
    for (const [text, parts] of cases) expect(noteParts(text), text).toEqual(parts);
  });
});

describe('a link between notes', () => {
  const names = {
    root: 'notes',
    files: ['notes/Home.md', 'notes/work/Plan.md', 'notes/home/Plan.md', 'notes/home/deep/er/Seeds.md', 'notes/home/Release 1.2.md', 'notes/files/Bed.png', 'notes/Cafe\u0301.md'],
    all: true,
  };
  it('finds the note by its name, as Obsidian does', () => {
    const cases: Array<[from: string, link: string, found: string | null]> = [
      ['notes/work/x.md', 'Seeds', 'notes/home/deep/er/Seeds.md'],
      ['notes/work/x.md', 'seeds.MD', 'notes/home/deep/er/Seeds.md'],
      ['notes/work/x.md', 'Release 1.2', 'notes/home/Release 1.2.md'],
      ['notes/work/x.md', 'Bed.png', 'notes/files/Bed.png'],
      ['notes/work/x.md', 'Caf\u00e9', 'notes/Cafe\u0301.md'],
      // Of two, the one beside it, unless the link says which.
      ['notes/home/x.md', 'Plan', 'notes/home/Plan.md'],
      ['notes/work/x.md', 'Plan', 'notes/work/Plan.md'],
      ['notes/work/x.md', 'home/Plan', 'notes/home/Plan.md'],
      ['notes/work/x.md', '../home/Plan', 'notes/home/Plan.md'],
      ['notes/work/x.md', 'er/Seeds', 'notes/home/deep/er/Seeds.md'],
      ['notes/work/x.md', '', 'notes/work/x.md'],
      ['notes/work/x.md', 'eeds', null],
      ['notes/work/x.md', 'work/Seeds', null],
      ['notes/work/x.md', '../../../Seeds', null],
    ];
    for (const [from, link, found] of cases) expect(findNote(names, from, link), `${link} in ${from}`).toBe(found);
  });

  it("follows a Markdown link's address from the note, then from the vault's top", () => {
    expect([besideNote('notes/work/x.md', '../home/Plan.md'), belowRoot('notes', '../home/Plan.md')]).toEqual(['notes/home/Plan.md', null]);
    expect([besideNote('notes/work/x.md', 'home/Plan.md'), belowRoot('notes', 'home/Plan.md')]).toEqual(['notes/work/home/Plan.md', 'notes/home/Plan.md']);
    expect([besideNote('x.md', '../../etc/passwd'), belowRoot('', '../../etc/passwd')]).toEqual([null, null]);
    expect(splitAddress('C%23%20notes.md#Early%20greens')).toEqual({ note: 'C# notes.md', heading: 'Early greens' });
    expect(splitAddress('src/main.ts:42')).toEqual({ note: 'src/main.ts', heading: null });
    expect(splitAddress('#user-content-fn-1')).toEqual({ note: '', heading: 'user-content-fn-1' });
  });

  it("finds a heading by its words, from Obsidian's links and GitHub's", () => {
    for (const named of ['Early greens: what & when', 'Early greens what & when', 'early-greens-what--when']) {
      expect(headingKey(named), named).toBe(headingKey('Early greens: what & when'));
    }
    expect(headingKey('Greens')).not.toBe(headingKey('Early greens'));
  });

  it('shows its own words, else the note and heading, and stays as written in code', () => {
    const cases: Array<[string, string]> = [
      ['[[Seed List]]', '<note-link to="Seed List">Seed List</note-link>'],
      ['[[Seed List#Tomatoes]]', '<note-link to="Seed List#Tomatoes">Seed List › Tomatoes</note-link>'],
      ['[[#Tomatoes]]', '<note-link to="#Tomatoes">Tomatoes</note-link>'],
      ['**[[Seed_List_2|the seeds]]**', '<strong><note-link to="Seed_List_2">the seeds</note-link></strong>'],
      ['![[Bed layout.png|300]]', '<note-link to="Bed layout.png" embed="" width="300">Bed layout.png</note-link>'],
      ['![[Bed layout.png|300x200]]', '<note-link to="Bed layout.png" embed="" width="300" height="200">Bed layout.png</note-link>'],
      ['![[Bed layout.png|the beds]]', '<note-link to="Bed layout.png" embed="">Bed layout.png</note-link>'],
      ['`[[a]]` and [[]]', '<code>[[a]]</code> and [[]]'],
      ['[see [[a]]](https://example.com)', '<a href="https://example.com">see [[a]]</a>'],
    ];
    for (const [text, shown] of cases) expect(html(text), text).toBe(`<p>${shown}</p>`);
    // In a table, where the bar is written `\|`.
    expect(html('| A |\n|---|\n| [[Seed List\\|seeds]] |')).toContain('<td class="short"><note-link to="Seed List">seeds</note-link></td>');
  });
});

describe("a Markdown picture's words", () => {
  it('may end in its size', () => {
    expect(sizedWords('The beds|300')).toEqual(['The beds', { width: 300 }]);
    expect(sizedWords('The beds | 300x200')).toEqual(['The beds', { width: 300, height: 200 }]);
    expect(sizedWords('300')).toEqual(['', { width: 300 }]);
    expect(sizedWords('Beds | sheds')).toEqual(['Beds | sheds', {}]);
  });
});

describe('a callout', () => {
  it('takes its kind, fold and title from the first line', () => {
    const cases: Array<[string, string]> = [
      ['> [!warning] Frost *moved*\n> Cover the beds.\n> \n> - all', '<note-callout kind="warning" fold=""><note-callout-title kind="warning" fold="">Frost <em>moved</em></note-callout-title><div class="callout-body"><p>Cover the beds.</p><ul><li>all</li></ul></div></note-callout>'],
      ['> [!quote]- From [[Ann]]\n> Hi.', '<note-callout kind="quote" fold="-"><note-callout-title kind="quote" fold="-">From <note-link to="Ann">Ann</note-link></note-callout-title><div class="callout-body"><p>Hi.</p></div></note-callout>'],
      // Another name for a kind, no title, no text; a kind Obsidian doesn't have.
      ['> [!CAUTION]', '<note-callout kind="warning" fold=""><note-callout-title kind="warning" fold="">Caution</note-callout-title></note-callout>'],
      ['> [!garden]+\n> Text', '<note-callout kind="note" fold="+"><note-callout-title kind="note" fold="+">Garden</note-callout-title><div class="callout-body"><p>Text</p></div></note-callout>'],
      // A name every JavaScript object has.
      ['> [!constructor] T', '<note-callout kind="note" fold=""><note-callout-title kind="note" fold="">T</note-callout-title></note-callout>'],
      ['> Only [!note] a quote', '<blockquote><p>Only [!note] a quote</p></blockquote>'],
    ];
    for (const [text, shown] of cases) expect(html(text), text).toBe(shown);
  });

  it('may hold another', () => {
    expect(html('> [!note] One\n> > [!tip] Two\n> > In.')).toContain('<div class="callout-body"><note-callout kind="tip"');
  });
});

describe('the look', () => {
  it('refuses a file nested so deep that drawing it would take the window with it', () => {
    expect(html(`${'> '.repeat(100)}x`)).toContain('x');
    expect(() => html(`${'>'.repeat(1650)} x`)).toThrow(/nested too deep/);
    expect(() => html(`${'> - '.repeat(600)}x`)).toThrow(/nested too deep/);
  });
  it('leaves out comments', () => {
    expect(html('One\n\n<!-- for\nwriters -->\n\nTwo <!-- x --> three')).toBe('<p>One</p><p>Two  three</p>');
  });

  it("strikes a finished task's own words, not the list below it", () => {
    expect(html('- [x] Build\n  - [ ] Buy')).toMatch(/<input[^>]*checked=""\/> <span class="task-done">Build<\/span><ul/);
    expect(html('- [ ] Buy')).not.toContain('task-done');
  });

  it('keeps the short cells of a column whole only when all of them are short', () => {
    const shown = html('| When | What |\n|---|---|\n| 2027-01-15 | A sentence that is longer than a name |\n| soon | Short |');
    expect(shown).toContain('<td class="short">2027-01-15</td><td>A sentence');
    expect(shown).toContain('<td class="short">soon</td><td>Short</td>');
  });
});

// What Obsidian 1.16's own renderer made of each on 2026-12-27.
describe("Obsidian's highlights", () => {
  it('are words between two `==`, without a space inside them', () => {
    const cases: Array<[string, string]> = [
      ['a ==b c== d', '<p>a <mark>b c</mark> d</p>'],
      ['a==b==c', '<p>a<mark>b</mark>c</p>'],
      ['==**b** `c`==', '<p><mark><strong>b</strong> <code>c</code></mark></p>'],
      ['**==b==**', '<p><strong><mark>b</mark></strong></p>'],
      ['==a====b==', '<p><mark>a</mark><mark>b</mark></p>'],
      ['==a=b==', '<p><mark>a=b</mark></p>'],
      ['x ==a **b== c**', '<p>x <mark>a **b</mark> c**</p>'],
      ['==a\n**b\nc**== d', '<p><mark>a<strong>bc</strong></mark> d</p>'],
      ['> ==a\n> b==', '<blockquote><p><mark>ab</mark></p></blockquote>'],
      ['# ==h==', '<h1><mark>h</mark></h1>'],
      ['==[[N]]==', '<p><mark><note-link to="N">N</note-link></mark></p>'],
      ['==(0, 1]== [==a [b] c==]', '<p><mark>(0, 1]</mark> [<mark>a [b] c</mark>]</p>'],
      ['==🔴 b==', '<p><mark data-colour="red"> b</mark></p>'],
    ];
    for (const [text, want] of cases) expect(html(text), text).toBe(want);
    for (const text of ['a == b == c', 'a ==b ==c', '== b==', '==b ==', '====', '==a', 'a==']) expect(html(text), text).toBe(`<p>${text}</p>`);
    expect(html('==a\n\nb==')).toBe('<p>==a</p><p>b==</p>');
    expect(html('`==b==` \\==b==')).toBe('<p><code>==b==</code> ==b==</p>');
  });
});

describe("Obsidian's comments", () => {
  it('are left out, in a line and over several', () => {
    const cases: Array<[string, string]> = [
      ['a %%b%% c', '<p>a c</p>'],
      ['a%%%%b', '<p>ab</p>'],
      ['**a**%%b%% c', '<p><strong>a</strong> c</p>'],
      ['a%%b%%%%c%% d', '<p>a d</p>'],
      ['==a %%b%% c==', '<p><mark>a c</mark></p>'],
      ['%%\nb\n\n- c\n%%\n\nd', '<p>d</p>'],
      ['a\n%%\nb\n%%\nc', '<p>a</p><p>c</p>'],
      ['%%\nb\n%% **c** [d](https://x.y) %%e%%', '<p><strong>c</strong> <a href="https://x.y">d</a> </p>'],
      ['> %%\n> b\n> %%\n> c', '<blockquote><p>c</p></blockquote>'],
      ['%%\n```\nx %%\n\nafter', '<p>after</p>'],
      // To the end of the list item, also with its lines not indented; and none without an end below.
      ['- %% b\n\nc\n\n%%d%%', '<ul><li></li></ul><p>c</p><p></p>'],
      ['- a\n  %%\nb\n  %%\n\nc', '<ul><li>a</li></ul><p>c</p>'],
      ['a\n\n%% b\n\n- c', '<p>a</p><p>%% b</p><ul><li>c</li></ul>'],
      ['> %% b\n\nc', '<blockquote><p>%% b</p></blockquote><p>c</p>'],
    ];
    for (const [text, want] of cases) expect(html(text), text).toBe(want);
  });

  it('are not a sign or two of percent, nor in code', () => {
    for (const text of ['a %% b', '50% of 60%', 'a %%bc%', '5 % % 6']) expect(html(text), text).toBe(`<p>${text}</p>`);
    expect(html('`%%b%%`')).toBe('<p><code>%%b%%</code></p>');
    expect(html('```\n%%b%%\n```')).toBe('<pre><code>%%b%%</code></pre>');
  });
});

describe('what keeps the marks as written', () => {
  it('is a formula, where `%%` is a comment of its own', () => {
    const shown = (text: string) => expect(html(`${text}\n\nRest\n\n# After`), text);
    // Also with a line like a list's or a quote's in it, an empty one, and in a list or a quote.
    for (const text of ['$$\n\\begin{a}\n%% first\nx ==y== z\n$$', 'Before:\n$$\nx\n+ c\n%% first\n+ d\n$$', '$$\nx\n\n%% first\ny\n$$', '> $$\n> %% first\n> $$', '- $$\n  %% first\n  $$', '$$$\n%% first\n$$$', '$$\na $$ b\n%% first $$']) {
      shown(text).toMatch(/%% first.*<p>Rest<\/p><h1>After<\/h1>$/);
      // A stray `$$` before it changes nothing.
      for (const stray of ['```sql\nDO $$\n$$;\n```', '%%\n$$ todo\n%%', '- $$ Cafe', '> $$ a']) shown(`${stray}\n\nw ==m== %%c%%\n\n${text}`).toMatch(/<p>w <mark>m<\/mark> <\/p>.*%% first.*<p>Rest<\/p>/);
      shown(text).not.toContain('<mark>');
    }
    // In a list item its lines needn't be indented.
    for (const text of ['- $$\nx\n%% first\n$$', '1. a\n   $$\n   %% first\n$$']) shown(`${text}\n2. b`).toMatch(/^<[uo]l><li>[^]*%% first[^]*<li>b<\/li><\/ol><p>Rest<\/p><h1>/);
    // What isn't in one is as ever, and one without an end is none.
    expect(html('- a\n$$ b\n- c\n\n$$ a\n\n**b** %%c%%')).toBe('<ul><li>a$$ b</li><li>c</li></ul><p>$$ a</p><p><strong>b</strong> </p>');
    expect(html('$$\nx\n$$\n\n**b** ==c==\n\n- l\n\n$$\ny\n$$')).toBe('<p>$$x$$</p><p><strong>b</strong> <mark>c</mark></p><ul><li>l</li></ul><p>$$y$$</p>');
    expect(html('- $$ **Cafe** ==one==\n\n> q %%c%%')).toBe('<ul><li>$$ <strong>Cafe</strong> <mark>one</mark></li></ul><blockquote><p>q </p></blockquote>');
    expect(html('$$a==b$$ and **c**')).toBe('<p>$$a==b$$ and <strong>c</strong></p>');
    // Prices aren't one.
    expect(html('from $5 ==to $10== or **$20**')).toBe('<p>from $5 <mark>to $10</mark> or <strong>$20</strong></p>');
  });

  it("is a link's name", () => {
    const link = (to: string, words = to) => `<note-link to="${to}">${words}</note-link>`;
    expect(html('[[a%%b]] and [[c%%d]]')).toBe(`<p>${link('a%%b')} and ${link('c%%d')}</p>`);
    expect(html('[[N|==a==]] [[a_b_c]]')).toBe(`<p>${link('N', '==a==')} ${link('a_b_c')}</p>`);
    expect(html('[a==b](https://x.y/?q==c)')).toBe('<p><a href="https://x.y/?q==c">a==b</a></p>');
    expect(html('| [[N\\|a]] |\n|---|')).toContain(link('N', 'a'));
    expect(html('[[1]](https://x.y) `[[N]]`')).toBe('<p><a href="https://x.y">[1]</a> <code>[[N]]</code></p>');
  });

  it('is any file outside a vault', () => {
    const plain = (text: string) => renderToStaticMarkup(createElement(ReactMarkdown, { remarkPlugins: [remarkGfm, remarkNote] }, text));
    expect(plain('see [[1]]\n\n[1]: https://x.y')).toBe('<p>see [<a href="https://x.y">1</a>]</p>');
    for (const text of ['Needs numpy==1.24 and pandas==2.0 to run.', '%%time measures a cell.']) expect(plain(text)).toBe(`<p>${text}</p>`);
  });
});

describe('line breaks', () => {
  it('are drawn for `<br>`, and no other HTML is', () => {
    expect(html('a<br>b<BR />c <br> d')).toBe('<p>a<br/>b<br/>c<br/>d</p>');
    expect(html('| a<br>b | c |\n|---|---|')).toBe('<table><thead><tr><th>a<br/>b</th><th>c</th></tr></thead></table>');
    expect(html('a\n\n<br>\n\nb')).toBe('<p>a</p><br/><p>b</p>');
    expect(html('<br>\nb')).toBe('<p><br/>b</p>');
    expect(html('a<b>b</b> <br onload=x>')).not.toContain('<b');
  });

  it("are at a line's end where the vault has them", () => {
    expect(html('a\nb')).toBe('<p>ab</p>');
    expect(html('a\n**b\nc**\n\nd', 'breaks')).toBe('<p>a<br/><strong>b<br/>c</strong></p><p>d</p>');
    expect(html('- a\n  b\n- c', 'breaks')).toBe('<ul><li>a<br/>b</li><li>c</li></ul>');
    expect(html('a %%b%%\nc', 'breaks')).toBe('<p>a <br/>c</p>');
    expect(html('==a\nb==', 'breaks')).toBe('<p><mark>a<br/>b</mark></p>');
    expect(html('```\na\nb\n```', 'breaks')).toBe('<pre><code>ab</code></pre>');
    expect(html('> [!note] T\n> a\n> b', 'breaks')).toContain('<p>a<br/>b</p>');
  });
});
