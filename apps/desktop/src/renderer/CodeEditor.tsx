// The Files pane's editor: CodeMirror 6, as Claude Code's desktop app has
// (its bundle, read 2026-11-30), with line numbers, folding and code in
// colour. Claude colours with Shiki's grammars and falls back to
// CodeMirror's own parsers; Koda uses CodeMirror's parsers
// (`@codemirror/language-data`, each language loaded when a file needs it).
//
// The page's content policy takes styles only from the app's own files, and
// CodeMirror styles itself with rules made at run time. On a document it
// puts them in a `<style>` element, which the policy refuses; in a shadow
// root it uses constructed style sheets, which the policy allows. So the
// editor lives in a shadow root. The app's colours reach it as CSS
// variables, which cross into it, so it follows light and dark by itself.
import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands';
import {
  bracketMatching,
  foldGutter,
  foldKeymap,
  HighlightStyle,
  indentOnInput,
  indentUnit,
  LanguageDescription,
  syntaxHighlighting,
} from '@codemirror/language';
import { languages } from '@codemirror/language-data';
import { Annotation, Compartment, EditorState, type Extension, StateEffect, StateField, type TransactionSpec } from '@codemirror/state';
import { Decoration, type DecorationSet, drawSelection, EditorView, highlightActiveLine, highlightActiveLineGutter, keymap, lineNumbers, ViewPlugin, type ViewUpdate } from '@codemirror/view';
import { tags as t } from '@lezer/highlight';
import { useEffect, useRef, useState } from 'react';
import { FileComments } from './CommentLayer';
import { changedPart, lastUpTo } from './findText';

/** The colours of code: the same as the conversation's code blocks, and more kinds. */
export const codeColours = HighlightStyle.define([
  { tag: [t.keyword, t.modifier, t.controlKeyword, t.operatorKeyword, t.definitionKeyword, t.moduleKeyword], color: 'var(--purple)' },
  { tag: [t.typeName, t.className, t.namespace, t.tagName, t.standard(t.variableName)], color: 'var(--purple)' },
  { tag: [t.string, t.special(t.string), t.regexp, t.character, t.inserted], color: 'var(--green)' },
  { tag: [t.comment, t.lineComment, t.blockComment, t.docComment], color: 'var(--muted)', fontStyle: 'italic' },
  { tag: [t.number, t.bool, t.null, t.atom, t.unit, t.escape], color: 'var(--amber)' },
  { tag: [t.function(t.variableName), t.function(t.propertyName), t.macroName, t.labelName], color: 'var(--blue)' },
  { tag: [t.attributeName, t.propertyName, t.definition(t.propertyName)], color: 'var(--orange)' },
  { tag: [t.meta, t.processingInstruction, t.annotation, t.self], color: 'var(--accent)' },
  { tag: [t.deleted, t.invalid], color: 'var(--danger)' },
  { tag: t.heading, fontWeight: '600', color: 'var(--blue)' },
  { tag: t.strong, fontWeight: '600' },
  { tag: t.emphasis, fontStyle: 'italic' },
  { tag: t.strikethrough, textDecoration: 'line-through' },
  { tag: [t.link, t.url], color: 'var(--accent)', textDecoration: 'underline' },
]);

/** The editor's look, from the app's colour tokens. */
const look = EditorView.theme({
  '&': { height: '100%', backgroundColor: 'var(--bg)', color: 'var(--text)', fontSize: '12px' },
  '&.cm-focused': { outline: 'none' },
  '.cm-scroller': { fontFamily: 'var(--mono)', lineHeight: '1.55' },
  '.cm-content': { padding: '10px 0', caretColor: 'var(--text)' },
  '.cm-line': { padding: '0 12px 0 6px' },
  '.cm-cursor, .cm-dropCursor': { borderLeftColor: 'var(--text)' },
  '&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, ::selection': {
    backgroundColor: 'color-mix(in srgb, var(--accent) 30%, transparent)',
  },
  '.cm-gutters': { backgroundColor: 'var(--bg)', color: 'var(--muted)', border: 'none' },
  '.cm-lineNumbers .cm-gutterElement': { padding: '0 4px 0 12px', minWidth: '24px' },
  '.cm-activeLine': { backgroundColor: 'var(--hover)' },
  '.cm-activeLineGutter': { backgroundColor: 'transparent', color: 'var(--text)' },
  '.cm-commented': { backgroundColor: 'var(--comment)' },
  '.cm-commenting': { backgroundColor: 'var(--commenting)' },
  '.cm-found': { backgroundColor: 'rgba(255, 200, 0, 0.35)' },
  '.cm-found-current': { backgroundColor: 'rgba(255, 150, 0, 0.75)' },
  '.cm-foldPlaceholder': { backgroundColor: 'transparent', border: 'none', color: 'var(--muted)' },
  '.cm-matchingBracket': { backgroundColor: 'var(--selected)', outline: 'none' },
});

/** The language for a file's name, or null when CodeMirror has none for it. */
export function languageFor(path: string): LanguageDescription | null {
  return LanguageDescription.matchFilename(languages, path.split('/').pop() ?? path);
}

/** Marks the text read again from disk, which isn't an edit. */
const fromDisk = Annotation.define<boolean>();

/** The commented text to mark, in place of what was marked. */
export const setMarks = StateEffect.define<Array<{ start: number; end: number; open: boolean }>>();

/** The commented text, marked; it moves with the text around it. */
const marks = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(now, tr) {
    let next = now.map(tr.changes);
    for (const effect of tr.effects) {
      if (!effect.is(setMarks)) continue;
      const ranges = effect.value
        .filter((m) => m.end > m.start && m.end <= tr.state.doc.length)
        .map((m) => Decoration.mark({ class: m.open ? 'cm-commenting' : 'cm-commented' }).range(m.start, m.end));
      next = Decoration.set(ranges, true);
    }
    return next;
  },
  provide: (field) => EditorView.decorations.from(field),
});

/** What Find has found (`FileFind.tsx`): where each match begins, how long they are, and which is the current one. */
interface Found {
  starts: readonly number[];
  length: number;
  current: number;
}
export const setFound = StateEffect.define<Found | null>();
const foundField = StateField.define<Found | null>({
  create: () => null,
  update(now, tr) {
    for (const effect of tr.effects) if (effect.is(setFound)) return effect.value;
    // Other text: it is looked through again at once.
    return tr.docChanged ? null : now;
  },
});
const foundMark = Decoration.mark({ class: 'cm-found' });
const currentMark = Decoration.mark({ class: 'cm-found-current' });
/** A line of a whole file is on screen in one piece: no more of its matches are marked than this, around the current one. */
const MAX_MARKS = 2_000;
/** The matches on screen, marked: a common letter has far too many in all. */
const foundMarks = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;
    constructor(view: EditorView) {
      this.decorations = this.marked(view);
    }
    update(u: ViewUpdate) {
      if (u.docChanged || u.viewportChanged || u.state.field(foundField) !== u.startState.field(foundField)) this.decorations = this.marked(u.view);
    }
    marked(view: EditorView): DecorationSet {
      const found = view.state.field(foundField);
      if (!found) return Decoration.none;
      const { starts, length, current } = found;
      const ranges = view.visibleRanges.flatMap(({ from, to }) => {
        const [first, last] = [lastUpTo(starts, from - length) + 1, lastUpTo(starts, to - 1)];
        const begin = Math.max(first, Math.min(current - MAX_MARKS / 2, last + 1 - MAX_MARKS));
        const inView = [];
        for (let i = begin; i <= Math.min(last, begin + MAX_MARKS - 1); i++) {
          inView.push((i === current ? currentMark : foundMark).range(starts[i], starts[i] + length));
        }
        return inView;
      });
      return Decoration.set(ranges, true);
    }
  },
  { decorations: (plugin) => plugin.decorations },
);

const tabs = (size: number): Extension => [EditorState.tabSize.of(size), indentUnit.of(' '.repeat(size))];

/**
 * The change to `text`, read again from disk. Only what differs is replaced,
 * and a cursor or a selection in it becomes a cursor at the same line and
 * column: mapped through, a selection became all that was replaced, for the
 * next key to type over.
 */
export function readAgain(state: EditorState, text: string): TransactionSpec {
  const part = changedPart(state.doc.toString(), text);
  const changes = state.changes(part);
  const { from, to, head } = state.selection.main;
  // Around it, too, while that doesn't select more than there was.
  const around = from < part.from && to > part.to && part.insert.length <= part.to - part.from;
  // A cursor at its end is in the last line that changed, unless it begins the next one.
  const last = from === to && to === part.to && part.to > part.from && state.doc.lineAt(to).from < to;
  const apart = to <= part.from || (from >= part.to && !last) || around;
  if (apart) return { changes, annotations: fromDisk.of(true) };
  const was = state.doc.lineAt(head);
  const doc = changes.apply(state.doc);
  const line = doc.line(Math.min(was.number, doc.lines));
  return { changes, selection: { anchor: Math.min(line.from + head - was.from, line.to) }, annotations: fromDisk.of(true) };
}

interface Props {
  /** The file's path in the thread's folder: a new path starts a new editor (and a new undo history). */
  path: string;
  text: string;
  wrap: boolean;
  tabSize: number;
  onChange(text: string): void;
  /** The prompt box that comments on its lines wait in (`drafts.ts`); none, no comments. */
  commentBox?: string | null;
  /** Told the editor, and null as it goes. */
  onEditor?(editor: EditorView | null): void;
}

export function CodeEditor({ path, text, wrap, tabSize, onChange, commentBox, onEditor }: Props) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  // The same editor, for what is drawn over it; and what it is told of selections and edits.
  const [editor, setEditor] = useState<EditorView | null>(null);
  const heard = useRef<(() => void) | null>(null);
  // The file the editor holds: while another opens, still the one before.
  const [held, setHeld] = useState<string | null>(null);
  const changed = useRef(onChange);
  changed.current = onChange;
  const told = useRef(onEditor);
  told.current = onEditor;
  const parts = useRef({ language: new Compartment(), wrap: new Compartment(), tabs: new Compartment() });
  const settings = useRef({ wrap, tabSize });
  settings.current = { wrap, tabSize };

  // One editor for the pane's life, in its own shadow root.
  useEffect(() => {
    const el = host.current!;
    const root = el.shadowRoot ?? el.attachShadow({ mode: 'open' });
    const mount = document.createElement('div');
    mount.className = 'code-editor';
    mount.style.height = '100%';
    root.replaceChildren(mount);
    view.current = new EditorView({ parent: mount, root });
    setEditor(view.current);
    told.current?.(view.current);
    return () => {
      view.current?.destroy();
      view.current = null;
      setEditor(null);
      told.current?.(null);
    };
  }, []);

  // A file opened: a fresh state, then its language when it has loaded.
  useEffect(() => {
    const v = view.current;
    if (!v) return;
    const { language, wrap: wrapping, tabs: tabbing } = parts.current;
    v.setState(
      EditorState.create({
        doc: text,
        extensions: [
          lineNumbers(),
          foldGutter(),
          highlightActiveLineGutter(),
          highlightActiveLine(),
          drawSelection(),
          history(),
          indentOnInput(),
          bracketMatching(),
          syntaxHighlighting(codeColours),
          keymap.of([...defaultKeymap, ...historyKeymap, ...foldKeymap, indentWithTab]),
          language.of([]),
          wrapping.of(settings.current.wrap ? EditorView.lineWrapping : []),
          tabbing.of(tabs(settings.current.tabSize)),
          look,
          marks,
          foundField,
          foundMarks,
          EditorView.contentAttributes.of({ 'aria-label': 'File text' }),
          EditorView.updateListener.of((u) => {
            if (u.docChanged && !u.transactions.some((tr) => tr.annotation(fromDisk))) changed.current(u.state.doc.toString());
            if (u.docChanged || u.selectionSet || u.geometryChanged) heard.current?.();
          }),
        ],
      }),
    );
    setHeld(path);
    let current = true;
    void languageFor(path)
      ?.load()
      .then(
        (support) => current && view.current === v && v.dispatch({ effects: language.reconfigure(support) }),
        () => {},
      );
    return () => {
      current = false;
    };
    // The text at opening; later text arrives through the effect below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [path]);

  // The file read again from disk: its text replaces what the editor has.
  useEffect(() => {
    const v = view.current;
    if (!v) return;
    const now = v.state.doc.toString();
    if (now !== text) v.dispatch(readAgain(v.state, text));
  }, [text]);

  useEffect(() => {
    view.current?.dispatch({ effects: parts.current.wrap.reconfigure(wrap ? EditorView.lineWrapping : []) });
  }, [wrap]);
  useEffect(() => {
    view.current?.dispatch({ effects: parts.current.tabs.reconfigure(tabs(tabSize)) });
  }, [tabSize]);

  return (
    <>
      <div ref={host} className="files-text" data-testid="code-editor" />
      {editor && commentBox && held === path && <FileComments key={path} editor={editor} heard={heard} path={path} box={commentBox} />}
    </>
  );
}
