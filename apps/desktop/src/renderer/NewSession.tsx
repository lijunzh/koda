// A new session, before it exists: the prompt box, and under it the folder,
// the model and the mode it will start with, as Claude Code's desktop app
// opens "New session". The session starts with the first prompt. The folder
// is one that already has a session or one picked in the system's dialog;
// the main process checks that, so the page never sends a path of its own.
// `/` and `$` list the folder's skills; commands wait for the session.
import { Logo } from './Logo';
import { useEffect, useRef, useState } from 'react';
import type { Session, UserInput } from '../protocol/types.gen';
import { AttachButton, AttachmentChips, MentionList, useAttachments } from './Attachments';
import type { FoundFile } from './attach';
import { call } from './bridge';
import { CommandList, usePromptMenu } from './CommandMenu';
import { usePromptHistory } from './HistoryRecall';
import { type Command, type MenuItem, skillParts } from './commands';
import { BranchIcon, ChevronDownIcon, CloseIcon, FolderIcon } from './Icons';
import { type Entry, MenuButton } from './Menu';
import { type Mode, ModeMenu, ModelMenu } from './SessionControls';
import { byFolder, folderName, type SessionsState } from './sessions';

interface Props {
  sessions: SessionsState;
  /** The session is started: open it, and send `input` as its first turn. */
  onStarted(session: Session, input: UserInput[]): void;
  /** Close the pane, when there are others. */
  onClose?(): void;
}

/** What the server starts a session with, and what the user changed of it. */
interface Choice {
  provider: string;
  model: string;
  effort: string | null;
  mode: Mode;
}

const NO_COMMANDS: readonly Command[] = [];

export function NewSession({ sessions, onStarted, onClose }: Props) {
  const folders = byFolder(sessions)
    .map((group) => group.folder)
    .filter((folder): folder is string => Boolean(folder));
  // The folder worked in last leads, until the user picks one.
  const [picked, setPicked] = useState<string | null>(null);
  const folder = picked ?? folders[0] ?? null;
  const [defaults, setDefaults] = useState<Choice | null>(null);
  const [choice, setChoice] = useState<Choice | null>(null);
  const [text, setText] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);
  // Claude Code's Worktree toggle: off by default, offered in a git
  // repository; the session then works in a checkout of its own.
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
  const box = useRef<HTMLTextAreaElement>(null);
  // `@` looks in the folder the session will start in.
  const attach = useAttachments({ folder }, box);
  const menu = usePromptMenu(folder, NO_COMMANDS, box);
  const [cursorAt, setCursorAt] = useState<number | null>(null);
  // What was typed before, shared with sessions and the TUI: ↑/↓ and Ctrl+R.
  const recallHistory = usePromptHistory((typed: string) => {
    setText(typed);
    setCursorAt(typed.length);
  }, box);
  useEffect(() => {
    if (cursorAt === null) return;
    box.current?.setSelectionRange(cursorAt, cursorAt);
    setCursorAt(null);
  }, [cursorAt]);

  useEffect(() => box.current?.focus(), []);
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
        setChoice((now) => now ?? start);
      },
      () => {},
    );
    return () => {
      live = false;
    };
  }, []);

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

  const send = async () => {
    const prompt = text.trim();
    if ((!prompt && !attach.any) || starting) return;
    setStarting(true);
    setError(null);
    try {
      const where = folder ?? (await window.koda.pickFolder());
      if (!where) return;
      setPicked(where);
      const changed = choice && defaults && (choice.provider !== defaults.provider || choice.model !== defaults.model);
      const session = await window.koda.startSession({
        folder: where,
        ...(changed ? { provider: choice.provider, model: choice.model } : {}),
        ...(worktree && repository ? { worktree: true } : {}),
      });
      // The effort and the mode aren't part of starting a session: set them
      // before its first turn. Auto asks in the system's dialog, as ever.
      // One it already runs at, such as the saved one, needs no setting, and
      // one shown for another model (another window saved a new default since)
      // isn't this one's.
      const started = session.settings;
      const shown = started && choice && [started.model, started.alias].includes(choice.model);
      if (shown && choice.effort && choice.effort !== started.effort) await call('session/settings/update', { sessionId: session.id, effort: choice.effort });
      const mode = session.settings?.mode === 'plan' ? 'plan' : 'auto';
      if (choice && choice.mode !== mode) await window.koda.setMode(session.id, choice.mode);
      if (prompt) recallHistory.remember(prompt, session.id);
      onStarted(session, [...attach.input(prompt), ...skillParts(prompt, menu.skills)]);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setStarting(false);
    }
  };

  return (
    <main className="session-view new-session-view" data-testid="new-session">
      <header>
        <div className="heading">
          <h1>New session</h1>
        </div>
        {onClose && (
          <button className="close-pane icon-button" aria-label="Close pane" onClick={onClose}>
            <CloseIcon />
          </button>
        )}
      </header>
      <div className="new-session-body">
        <Logo size={72} />
        <p className="meta">Describe a task or ask a question. Koda works in the folder below.</p>
      </div>
      <div className="bottom">
        {error && <p className="problem">{error}</p>}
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
            <textarea
              ref={box}
              value={text}
              rows={3}
              placeholder="Describe a task or ask a question"
              aria-label="Prompt"
              onPaste={attach.onPaste}
              onChange={(e) => {
                setText(e.target.value);
                recallHistory.typed();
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
                  void send();
                }
              }}
            />
            <button
              className="send"
              aria-label="Send"
              onClick={() => void send()}
              disabled={(!text.trim() && !attach.any) || starting}
            >
              ↑
            </button>
          </div>
          <div className="composer-foot">
            <div className="foot-left">
              <AttachButton attach={attach} />
              <MenuButton label="Folder" entries={folderEntries} up>
                <FolderIcon />
                <span data-testid="new-session-folder">{folder ? folderName(folder) : 'Choose a folder'}</span>
                <span className="caret" aria-hidden>
                  <ChevronDownIcon size={14} />
                </span>
              </MenuButton>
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
            </div>
            <div className="foot-right">
              {choice && (
                <>
                  <ModelMenu
                    provider={choice.provider}
                    model={choice.model}
                    effort={choice.effort}
                    onModel={(model) => {
                      setChoice({ ...choice, model, effort: null });
                      void window.koda.saveDefaultModel({ provider: choice.provider, model }).catch(() => {});
                    }}
                    onEffort={(effort) => {
                      setChoice({ ...choice, effort });
                      void window.koda.saveDefaultEffort(effort).catch(() => {});
                    }}
                    onOther={(provider, model) => {
                      setChoice({ ...choice, provider, model, effort: null });
                      void window.koda.saveDefaultModel({ provider, model }).catch(() => {});
                    }}
                  />
                  <ModeMenu mode={choice.mode} onMode={(mode) => setChoice({ ...choice, mode })} />
                </>
              )}
            </div>
          </div>
        </div>
      </div>
    </main>
  );
}
