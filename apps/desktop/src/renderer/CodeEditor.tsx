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
import { Annotation, Compartment, EditorState, type Extension, StateEffect, StateField } from '@codemirror/state';
import { Decoration, type DecorationSet, drawSelection, EditorView, highlightActiveLine, highlightActiveLineGutter, keymap, lineNumbers } from '@codemirror/view';
import { tags as t } from '@lezer/highlight';
import { useEffect, useRef, useState } from 'react';
import { FileComments } from './CommentLayer';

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

const tabs = (size: number): Extension => [EditorState.tabSize.of(size), indentUnit.of(' '.repeat(size))];

interface Props {
  /** The file's path in the session's folder: a new path starts a new editor (and a new undo history). */
  path: string;
  text: string;
  wrap: boolean;
  tabSize: number;
  onChange(text: string): void;
  /** The prompt box that comments on its lines wait in (`drafts.ts`); none, no comments. */
  commentBox?: string | null;
}

export function CodeEditor({ path, text, wrap, tabSize, onChange, commentBox }: Props) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  // The same editor, for what is drawn over it; and what it is told of selections and edits.
  const [editor, setEditor] = useState<EditorView | null>(null);
  const heard = useRef<(() => void) | null>(null);
  // The file the editor holds: while another opens, still the one before.
  const [held, setHeld] = useState<string | null>(null);
  const changed = useRef(onChange);
  changed.current = onChange;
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
    return () => {
      view.current?.destroy();
      view.current = null;
      setEditor(null);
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
    if (now !== text) v.dispatch({ changes: { from: 0, to: now.length, insert: text }, annotations: fromDisk.of(true) });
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
