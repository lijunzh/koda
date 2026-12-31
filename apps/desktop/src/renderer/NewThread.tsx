// A new thread, before it exists: the prompt box, and under it the folder,
// the model and the mode it will start with, as Claude Code's desktop app
// opens "New thread". The thread starts with the first prompt. The folder
// is one that already has a thread or one picked in the system's dialog;
// the main process checks that, so the page never sends a path of its own.
// `/` and `$` list the folder's skills, and `/` the commands that work without
// a thread; another says that it needs one, and never goes to the model.
import { addNewThreadDictated, keepNewThreadText, newThreadDictated, newThreadText } from './newThreadText';
import { reason } from './jobs';
import { Logo } from './Logo';
import { useEffect, useId, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import type { Thread } from '../protocol/types.gen';
import { AttachButton, AttachmentChips, MentionList, useAttachments } from './Attachments';
import type { FoundFile } from './attach';
import { appAction } from './appActions';
import { call } from './bridge';
import { CommandList, usePromptMenu } from './CommandMenu';
import { unseen } from './comments';
import { marked } from './dictatedText';
import { DictationHint, ListeningRow, usePromptDictation } from './PromptDictation';
import { added, draftBox } from './dictation';
import { carriedOver, draftOf, editDraft, fieldSetter, useDraft, withBack } from './drafts';
import { usePromptHistory } from './HistoryRecall';
import { type Command, commandOf, COMMANDS, type MenuItem, notYet, skillParts, START_COMMANDS, takesNothing } from './commands';
import { BranchIcon, ChevronDownIcon, CloseIcon, FolderIcon } from './Icons';
import { type Entry, MenuButton } from './Menu';
import type { FirstPrompt } from './Pane';
import { resume } from './resume';
import { type Mode, ModeMenu, ModelMenu, modelsOf } from './ThreadControls';
import { byFolder, folderName, type ThreadsState } from './threads';
import { windowOpen } from './useDialog';

interface Props {
  threads: ThreadsState;
  /** The thread is started: open it, and send `firstPrompt` as its first turn. */
  onStarted(thread: Thread, firstPrompt: FirstPrompt): void;
  /** The pane the page is in, by its key: what is typed is kept by it. */
  pane: number;
  /**
   * The project it starts in: the page is then only the box, for the project's
   * page to hold, and what is in it is kept for when that shows again. Without
   * a main folder the box asks for one. `promptAt` changes when the cursor is
   * wanted in it.
   */
  project?: { id: string; name: string; folder: string | null; promptAt: number };
  /** Open a thread there already, by its id, for `/resume <id>`. */
  onResume(id: string, archived: boolean): void;
  /** Close the pane, when there are others. */
  onClose?(): void;
}

/** What the server starts a thread with, and what the user changed of it. */
interface Choice {
  provider: string;
  model: string;
  effort: string | null;
  mode: Mode;
}

export function NewThread({ pane, threads, project, onStarted, onResume, onClose }: Props) {
  const folders = byFolder(threads)
    .map((group) => group.folder)
    .filter((folder): folder is string => Boolean(folder));
  // The folder worked in last leads, until the user picks one.
  const [picked, setPicked] = useState<string | null>(null);
  // The one the page opened with: a thread that works in another folder
  // meanwhile moves that folder up, and not this one from under the prompt.
  const led = useRef<string | null>(null);
  led.current ??= folders[0] ?? null;
  const folder = project ? (project.folder ?? picked) : (picked ?? led.current);
  const [defaults, setDefaults] = useState<Choice | null>(null);
  const [choice, setChoice] = useState<Choice | null>(null);
  // A project's box is kept as a thread's is.
  const draftKey = `project:${project?.id ?? ''}`;
  const [draft, edit] = useDraft(draftKey);
  const [own, setOwn] = useState(() => (project ? '' : newThreadText(pane)));
  useEffect(() => {
    if (!project) keepNewThreadText(pane, own);
  }, [pane, own]);
  const text = project ? draft.text : own;
  const setText = project ? fieldSetter(edit, 'text') : setOwn;
  const [ownError, setOwnError] = useState<string | null>(null);
  const error = project ? draft.error : ownError;
  const setError = project ? fieldSetter(edit, 'error') : setOwnError;
  const [starting, setStarting] = useState(false);
  // Claude Code's Worktree toggle: off by default, offered in a git
  // repository; the thread then works in a checkout of its own.
  const [worktree, setWorktree] = useState(false);
  const [repository, setRepository] = useState(false);
  useEffect(() => {
    let live = true;
    setRepository(false);
    if (folder) {
      void window.koda.isRepository(folder).then(
        (yes) => live && setRepository(yes),
        () => {},
      );
    }
    return () => {
      live = false;
    };
  }, [folder]);
  const view = useRef<HTMLElement>(null);
  // What is picked by now, for a command that waited meanwhile.
  const picks = useRef(choice);
  picks.current = choice;
  const box = useRef<HTMLTextAreaElement>(null);
  // `@` looks in the folder the thread will start in.
  const kept = project && {
    attachments: draft.attachments,
    setAttachments: fieldSetter(edit, 'attachments'),
    mentions: draft.mentions,
    setMentions: fieldSetter(edit, 'mentions'),
  };
  const attach = useAttachments({ folder }, box, kept);
  const menu = usePromptMenu(folder, START_COMMANDS, box);
  const [cursorAt, setCursorAt] = useState<number | null>(null);
  // What is typed here is this page's alone, and so are the words said: both go with it. A project's stay in its box.
  const written = useRef(text);
  written.current = text;
  const boxKey = useId();
  const write = (_key: string, next: string, said: string) => {
    written.current = next;
    if (said) addNewThreadDictated(pane, said);
    // Drawn with the box's end, which puts the cursor in it.
    flushSync(() => setText(next));
  };
  const about = { folder, projectId: project?.id ?? null };
  const dictate = usePromptDictation(project ? draftBox(draftKey, about) : { key: boxKey, about, read: () => written.current, write }, box, Boolean(project));
  const dictating = dictate.listening !== null;
  // What was typed before, shared with threads and the TUI: ↑/↓ and Ctrl+R.
  const recallHistory = usePromptHistory((typed: string) => {
    setText(typed);
    setCursorAt(typed.length);
  }, box);
  useEffect(() => {
    if (cursorAt === null) return;
    box.current?.setSelectionRange(cursorAt, cursorAt);
    setCursorAt(null);
  }, [cursorAt]);

  useEffect(() => {
    // An open window keeps the keys, and a project's page is there to look at first.
    if (!windowOpen() && !project) box.current?.focus();
  }, []);
  useEffect(() => {
    if (project?.promptAt) box.current?.focus();
  }, [project?.promptAt]);
  // How many threads a project's box has started: each next one starts as a new page would.
  const [started, setStarted] = useState(0);
  useEffect(() => {
    let live = true;
    void call('state/read', {}).then(
      (state) => {
        if (!live) return;
        const start: Choice = {
          provider: state.modelProvider,
          model: state.model,
          effort: state.effort ?? null,
          mode: state.mode === 'plan' ? 'plan' : 'auto',
        };
        setDefaults(start);
        setChoice((now) => (started ? start : (now ?? start)));
      },
      () => {},
    );
    return () => {
      live = false;
    };
  }, [started]);

  const folderEntries: Entry[] = [
    ...folders.map(
      (f): Entry => ({ type: 'item', id: f, label: folderName(f), detail: f, checked: f === folder, onPick: () => setPicked(f) }),
    ),
    ...(folders.length ? [{ type: 'separator' } as Entry] : []),
    {
      type: 'item',
      id: 'open',
      label: 'Open folder…',
      onPick: () => void window.koda.pickFolder().then((f) => f && setPicked(f)),
    },
  ];

  const pickMention = (file: FoundFile) => {
    const next = attach.choose(text, file);
    if (!next) return;
    setText(next.text);
    setCursorAt(next.cursor);
  };

  // What was picked is this thread's all the same.
  const unsaved = (e: unknown) => setError(`Koda couldn't save this for new threads: ${reason(e)}`);
  const pickModel = (provider: string, model: string) => {
    // What else was picked while the models were listed stays.
    setChoice((now) => now && { ...now, provider, model, effort: null });
    void window.koda.saveDefaultModel({ provider, model }).catch(unsaved);
  };

  /**
   * Run a command typed in the box, as a thread's box does (`runCommand` in
   * `ThreadView.tsx`). Returns why it couldn't run, or null.
   */
  const runCommand = async (command: Command, args: string): Promise<string | null> => {
    const problem = notYet(command);
    if (problem) return problem;
    switch (command.name) {
      case 'key':
        appAction('keys');
        return null;
      case 'schedule':
        appAction('scheduled');
        return null;
      case 'new':
        appAction('new');
        return null;
      case 'resume':
        // Another thread may be in this pane by the time it is found.
        if (args) await resume(args, (id, archived) => view.current && onResume(id, archived));
        else appAction('search');
        return null;
      case 'plan':
        if (!choice) return 'The mode menu shows once Koda is ready.';
        setChoice({ ...choice, mode: 'plan' });
        return null;
      case 'model':
        if (args && choice) {
          // Checked against the list, where a thread asks the server: it is
          // saved as the default for new ones.
          const { provider } = choice;
          const listed = await modelsOf(provider);
          if (!listed.length) return `Koda couldn't list the models of ${provider}, so it can't check ${args}.`;
          const found = listed.find((m) => [m.alias, m.id].some((name) => name?.toLowerCase() === args.toLowerCase()));
          if (!found) return `No model ${args} here. /model lists them.`;
          if (picks.current?.provider !== provider) return 'Another provider was picked meanwhile. Run /model again.';
          pickModel(provider, found.alias ?? found.id);
          return null;
        }
      // falls through: alone, it opens the menu.
      case 'provider': {
        const button = view.current?.querySelector<HTMLButtonElement>('.composer-foot button[aria-label="Model"]');
        if (!button) return 'The model menu shows once Koda is ready.';
        button.click();
        return null;
      }
      default:
        return `/${command.name} isn't available here.`;
    }
  };

  const send = async (whole = text, seen = true, dictated = false) => {
    const prompt = whole.trim();
    if ((!prompt && !attach.any) || starting) return;
    const typed = attach.any ? null : commandOf(prompt, COMMANDS);
    if (!typed) return start(prompt, choice?.mode, { whole, seen, dictated });
    // A command nobody saw as it is stays in the box, for an Enter of its own.
    if (!seen) return;
    const { command, args } = typed;
    // `/plan` with a prompt: that prompt starts the thread, in Plan.
    if (command.name === 'plan' && args) return start(args, 'plan', { whole, seen, dictated });
    // What follows a command that takes nothing stays in the box: it may be a prompt.
    if (args && START_COMMANDS.includes(command) && takesNothing(command)) return setError(`/${command.name} takes no arguments.`);
    if (command.name === 'skills' && !folder) return setError('Choose a folder first: /skills lists the skills there.');
    setError(null);
    if (command.name === 'help' || command.name === 'skills') {
      // The menu itself, as in a thread: every command, or the skills that match.
      const sign = command.name === 'help' ? '/' : '$';
      const word = sign + (command.name === 'skills' ? args.replace(/\s+/g, '-') : '');
      setText(word);
      setCursorAt(word.length);
      menu.show(word, command.name === 'help' ? 'commands' : 'skills');
      return;
    }
    setStarting(true);
    const problem = await runCommand(command, args)
      .catch((e: Error) => e.message)
      .finally(() => setStarting(false));
    setError(problem);
    // What was typed while it ran stays.
    if (!problem) setText((now) => (now === whole ? '' : now));
  };

  // What dictated words do once they are here: with what is picked by then.
  const latest = useRef(send);
  latest.current = send;

  /**
   * Start the thread with `prompt`, in `wanted`, from what the box said, `whole`.
   * Not `seen`, its words were dictated and nobody saw them as they are.
   */
  const start = async (prompt: string, wanted: Mode | undefined, { whole, seen, dictated }: { whole: string; seen: boolean; dictated: boolean }) => {
    setStarting(true);
    setError(null);
    // A project's box is empty for the next one at once: the page may be left
    // and shown again before this one has started. It comes back if it doesn't.
    const { attachments, mentions } = draftOf(draftKey);
    const spoken = project ? draftOf(draftKey).dictated : newThreadDictated(pane);
    const back = (error: string | null) =>
      editDraft(draftKey, (now) => ({ ...withBack(now, [{ text: whole, attachments, mentions, dictated: spoken }]), error }));
    if (project) {
      editDraft(draftKey, (now) => ({ ...now, text: dictated ? added(whole, now.text).trimStart() : '', attachments: [], mentions: [] }));
    }
    try {
      const where = folder ?? (await window.koda.pickFolder());
      if (!where) {
        if (project) back(null);
        return;
      }
      setPicked(where);
      const changed = choice && defaults && (choice.provider !== defaults.provider || choice.model !== defaults.model);
      const thread = await window.koda.startThread({
        folder: where,
        ...(changed ? { provider: choice.provider, model: choice.model } : {}),
        ...(worktree && repository ? { worktree: true } : {}),
        ...(project ? { project: project.id } : {}),
      });
      // The effort and the mode aren't part of starting a thread: set them
      // before its first turn. Auto asks in the system's dialog, as ever.
      // One it already runs at, such as the saved one, needs no setting, and
      // one shown for another model (another window saved a new default since)
      // isn't this one's.
      const started = thread.settings;
      const shown = started && choice && [started.model, started.alias].includes(choice.model);
      if (shown && choice.effort && choice.effort !== started.effort) await call('thread/settings/update', { threadId: thread.id, effort: choice.effort });
      const mode = thread.settings?.mode === 'plan' ? 'plan' : 'auto';
      if (wanted && wanted !== mode) await window.koda.setMode(thread.id, wanted);
      if (whole.trim()) recallHistory.remember(whole.trim(), thread.id);
      // What was typed while the last words came is the thread's: its box takes this one's place.
      const later = dictated && !project ? added(whole, written.current).trimStart() : '';
      if (later) {
        editDraft(thread.id, (draft) => ({ ...draft, text: later, dictated: spoken }));
        carriedOver.add(thread.id);
      }
      const input = marked(seen ? [...attach.input(prompt), ...skillParts(prompt, menu.skills)] : unseen(attach.input(prompt)), spoken);
      onStarted(thread, { input, held: { text: prompt, dictated: spoken, ...(project ? { attachments, mentions } : attach.clear()) } });
      if (project) {
        setWorktree(false);
        setStarted((n) => n + 1);
      }
    } catch (e) {
      if (project) back((e as Error).message);
      else setError((e as Error).message);
    } finally {
      setStarting(false);
    }
  };

  const prompt = (
      <div className="bottom">
        {error && <p className="problem">{error}</p>}
        {dictate.card}
        {dictate.problem}
        {dictate.status}
        <div className={`composer${attach.dragging ? ' dropping' : ''}`} {...attach.dropHandlers}>
          <MentionList attach={attach} onPick={pickMention} />
          <CommandList
            menu={menu}
            onPick={(item: MenuItem) => {
              const next = menu.choose(text, item);
              if (!next) return;
              setText(next.text);
              setCursorAt(next.cursor);
            }}
          />
          <AttachmentChips attach={attach} />
          {recallHistory.search}
          <div className="composer-row">
            {dictate.listening && (
              <ListeningRow
                dictate={dictate}
                shows={dictate.listening}
                text={text}
                label="Prompt"
                add={<AttachButton attach={attach} />}
                canSend={attach.any}
                onSend={(d) => void latest.current(d.text, d.shown, true)}
                onPasteFiles={attach.onPaste}
              />
            )}
            <textarea
              ref={box}
              hidden={dictating}
              value={text}
              rows={project ? 1 : 3}
              placeholder={project ? (starting ? 'Starting…' : `Start a thread in ${project.name}…`) : 'Describe a task or ask a question'}
              aria-label="Prompt"
              data-prompt-box
              onPaste={attach.onPaste}
              onChange={(e) => {
                setText(e.target.value);
                recallHistory.typed();
                dictate.read();
                attach.typed(e.target.value, e.target.selectionStart);
                menu.typed(e.target.value, e.target.selectionStart);
              }}
              onClick={(e) => {
                attach.typed(text, e.currentTarget.selectionStart);
                menu.typed(text, e.currentTarget.selectionStart);
              }}
              onBlur={() => {
                attach.closeSearch();
                menu.close();
              }}
              onKeyDown={(e) => {
                const listed = menu.listKey(e, text) || attach.listKey(e, text);
                if (listed !== false) {
                  e.preventDefault();
                  if (listed !== true) {
                    setText(listed.text);
                    setCursorAt(listed.cursor);
                  }
                  return;
                }
                if (recallHistory.key(e, text)) return;
                // Enter that confirms an input method's candidate doesn't send.
                if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && e.keyCode !== 229) {
                  e.preventDefault();
                  // Held: the press that came first sent it, or ran a command.
                  if (!e.repeat) void send();
                }
              }}
            />
            {dictate.button}
            {!dictating && (
              <button
                className="send"
                aria-label="Send"
                onClick={() => void send()}
                disabled={(!text.trim() && !attach.any) || starting}
              >
                ↑
              </button>
            )}
          </div>
          <div className="composer-foot">
            <div className="foot-left">
              {dictating ? (
                <DictationHint running={false} />
              ) : (
                <>
                  <AttachButton attach={attach} />
                  {project?.folder ? (
                    <span className="foot-folder" title={project.folder}>
                      <FolderIcon />
                      {folderName(project.folder)}
                    </span>
                  ) : (
                    <MenuButton label="Folder" entries={folderEntries} up>
                      <FolderIcon />
                      <span data-testid="new-thread-folder">{folder ? folderName(folder) : 'Choose a folder'}</span>
                      <span className="caret" aria-hidden>
                        <ChevronDownIcon size={14} />
                      </span>
                    </MenuButton>
                  )}
                  {repository && (
                    <button
                      className={worktree ? 'worktree-toggle on' : 'worktree-toggle'}
                      aria-pressed={worktree}
                      title="Work in a worktree of its own: a separate checkout, so the folder's files stay as they are"
                      onClick={() => setWorktree(!worktree)}
                    >
                      <BranchIcon />
                      Worktree
                    </button>
                  )}
                </>
              )}
            </div>
            <div className="foot-right">
              {choice && (
                <>
                  <ModelMenu
                    provider={choice.provider}
                    model={choice.model}
                    effort={choice.effort}
                    onModel={(model) => pickModel(choice.provider, model)}
                    onEffort={(effort) => {
                      setChoice({ ...choice, effort });
                      void window.koda.saveDefaultEffort(effort).catch(unsaved);
                    }}
                    onOther={pickModel}
                  />
                  <ModeMenu mode={choice.mode} onMode={(mode) => setChoice({ ...choice, mode })} onError={setError} />
                </>
              )}
            </div>
          </div>
        </div>
      </div>
  );
  if (project) {
    return (
      <section className="project-prompt" aria-label="New thread" ref={view}>
        {prompt}
      </section>
    );
  }
  return (
    <main className="thread-view new-thread-view" data-testid="new-thread" ref={view}>
      <header>
        <div className="heading">
          <h1>New thread</h1>
        </div>
        {onClose && (
          <button className="close-pane icon-button" aria-label="Close pane" onClick={onClose}>
            <CloseIcon />
          </button>
        )}
      </header>
      <div className="new-thread-body">
        <Logo size={72} />
        <p className="meta">Describe a task or ask a question. Koda works in the folder below.</p>
      </div>
      {prompt}
    </main>
  );
}
