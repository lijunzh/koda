import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { HeldBackCommand, Thread } from '../protocol/types.gen';
import type { Place, Selected } from './App';
import { call } from './bridge';
import { type Comment, commentInput, placed, promptParts, textIn } from './comments';
import { marked } from './dictatedText';
import { draftOf, editDraft, takeComments } from './drafts';
import { withDropped } from './steers';
import { appAction } from './appActions';
import { resume } from './resume';
import { INIT_PROMPT } from '../protocol/commands.gen';
import { type Command, COMMANDS, parseTokens, SHOW_GOAL } from './commands';
import { Composer } from './Composer';
import { ContextMeter } from './ContextMeter';
import type { ControlsState } from './controls';
import { CodeReview, Conversation, type ReviewActions, ShowChange } from './Conversation';
import { OpenFile } from './Markdown';
import { type Finding, fixMessage, loadDismissed, parseReview, saveDismissed, sendText } from './codeReview';
import type { TurnDiffs } from './diffs';
import { type Entry, MenuButton } from './Menu';
import { NextStepBox } from './NextStep';
import { PlanPanel } from './Plan';
import { PlanPane } from './PlanPane';
import { HeldBack, Requests } from './RequestCards';
import { answeredByUserOnly, asksBeforeCall, type Pending } from './requests';
import { environmentRows } from './environment';
import { reason } from './jobs';
import { ChevronDownIcon, CloseIcon, FolderIcon, ListIcon, PanelIcon } from './Icons';
import { ReviewPanel, type Walk } from './ReviewPanel';
import { ThreadControls } from './ThreadControls';
import { FolderMenu, ThreadDetails } from './ThreadDetails';
import { type PaneKind, type SideState, SidePanel, withPane } from './SidePanel';
import { leavePanel, poppedWindow, usePanel } from './sidePanels';
import type { SideChat } from './sideChat';
import { SideChatPane } from './SideChatPane';
import { TerminalPane } from './TerminalPane';
import { FilesPane, fileText } from './FilesPane';
import { BrowserPane } from './BrowserPane';
import { BackgroundTasks, ClearFinished, showTask, type Task, updateBlocking, useBackgroundTracking, useTasks } from './BackgroundTasks';
import { SubAgentPane } from './SubAgentPane';
import { folderName, type ListedThread, title } from './threads';
import { GoalIndicator } from './ThreadExtras';
import { AgentsDialog } from './AgentsDialog';
import { McpDialog } from './McpDialog';
import { folderInstructionFile } from './instructions';
import { InstructionsDialog } from './InstructionsDialog';
import { useNewSince } from './seen';
import { RewindPicker } from './Rewind';
import {
  lastGoalCheck,
  nextStep,
  proposedPlan,
  rewindChoices,
  rewindTarget,
  runningAgents,
  runningTurn,
  suggestedPrompt,
  type TranscriptState,
  type TurnView,
  type View,
  VIEWS,
  typedPrompt,
  dictatedOf,
} from './transcript';
import { useWorkingTree } from './workingTree';

/** Claude Code's names for its desktop views. */
/** A thread not open yet has no turns; one array, so nothing re-renders for it. */
const NO_TURNS: readonly TurnView[] = [];
const NONE_HELD: readonly HeldBackCommand[] = [];
const VIEW_NAMES: Record<View, string> = { normal: 'Normal', thinking: 'Thinking', verbose: 'Verbose' };

interface Props {
  selected: Selected;
  /** An archived thread: its conversation, and Unarchive in place of the prompt box. */
  archived?: boolean;
  /** The item a search result opened the thread at. */
  at?: Place;
  listed?: ListedThread;
  transcript: TranscriptState | null;
  view: View;
  onView(view: View): void;
  /** What the server waits on the user for in this thread. */
  requests: Pending[];
  /** The thread's side chat, and what it waits on the user for. */
  side: SideChat;
  sideRequests: Pending[];
  onAnswer(id: number | string, result: unknown): Promise<void>;
  controls: ControlsState | null;
  /** The turns' diffs the server sent while they ran. */
  diffs: TurnDiffs;
  planShown: boolean;
  /** Whether the thread details panel shows, in every pane. */
  detailsShown: boolean;
  onDetails(shown: boolean): void;
  /** Open a thread the server just made (a fork, or one on another provider). */
  onOpen(thread: Thread): void;
  /** Open a thread there already, by its id, for `/resume <id>`. */
  onResume(id: string, archived: boolean): void;
  /** Close the pane, when there are others. */
  onClose?(): void;
}

/** Why Compact waits. */
const COMPACT_LATER = 'A turn is running: compact when it ends.';

/**
 * The open thread, laid out as Claude Code's desktop app lays one out: its
 * title with a menu of what can be done with it; the conversation and the
 * prompt box; and, at the right, the Changes pane and the details panel.
 */
export function ThreadView({
  selected,
  archived,
  at,
  listed,
  transcript,
  view,
  onView,
  requests,
  side: sideChat,
  sideRequests,
  onAnswer,
  controls,
  diffs,
  planShown,
  detailsShown,
  onDetails,
  onOpen,
  onResume,
  onClose,
}: Props) {
  const [renaming, setRenaming] = useState<string | null>(null);
  // `/rewind` alone: the picker of the thread's prompts. A number, new
  // each time it is asked for, so asking again gives the open one the keys.
  const [rewinding, setRewinding] = useState(0);
  // Text in the prompt box, typed, recalled or suggested, closes the list, as
  // in the TUI: a prompt picked goes back only to an empty box.
  const closeRewind = useCallback(() => setRewinding(0), []);
  // A prompt that goes back into the box, as after a rewind.
  const [refill, setRefill] = useState<{ text: string; dictated: string[]; at: number } | null>(null);
  // The MCP servers dialog (`/mcp`), with every server's details open for `/mcp verbose`.
  const [mcpOpen, setMcpOpen] = useState<{ verbose?: boolean; server?: string } | null>(null);
  // What fills the context window, over the prompt box (`/context`, or a click on the meter).
  const [contextOpen, setContextOpen] = useState(false);
  // The Instructions window (the Activity panel's row, or `/memory`).
  const [instructionsOpen, setInstructionsOpen] = useState(false);
  const [agentsOpen, setAgentsOpen] = useState(false);
  // A file the Files pane is asked to open, as the instruction file.
  const [filesOpen, setFilesOpen] = useState<{ path: string; heading?: string | null; at: number } | null>(null);
  /** Take `turn` and every later one out of the history, and put its prompt back in the box, as the TUI does. */
  const rewind = (turn: TurnView) =>
    call('thread/revert', { threadId: selected.id, beforeTurnId: turn.id }).then(() => {
      const prompt = typedPrompt(turn);
      if (prompt) setRefill({ text: prompt, dictated: dictatedOf(turn), at: Date.now() });
    });
  // The side panel: whether it shows, whether it has the thread's width
  // (Expand), and the panes open in it. The thread's, kept while another
  // is on screen and back when it is (`sidePanels.ts`), as Claude Code's
  // panes are each thread's own.
  const [panel, updatePanel] = usePanel(selected.id);
  const { side, shown: sideShown, expanded, agent: agentTask } = panel;
  const { setSideState, setSideShown, setExpanded } = useMemo(
    () => ({
      setSideState: (next: SideState | ((state: SideState) => SideState)) =>
        updatePanel((p) => {
          const after = typeof next === 'function' ? next(p.side) : next;
          return after === p.side ? p : { ...p, side: after };
        }),
      setSideShown: (next: boolean | ((shown: boolean) => boolean)) =>
        updatePanel((p) => {
          const after = typeof next === 'function' ? next(p.shown) : next;
          return after === p.shown ? p : { ...p, shown: after };
        }),
      setExpanded: (expanded: boolean) => updatePanel((p) => (p.expanded === expanded ? p : { ...p, expanded })),
    }),
    [updatePanel],
  );
  // Left (another thread shown here, the pane closed), what only this
  // view draws goes; the shell, the page and the tabs stay.
  useEffect(() => () => leavePanel(selected.id), [selected.id]);
  // What a pane puts at the tab row's right (the Terminal's "⋯").
  const [paneActions, setPaneActions] = useState<Partial<Record<PaneKind, ReactNode>>>({});
  const terminalActions = useCallback((actions: ReactNode) => setPaneActions((a) => ({ ...a, terminal: actions })), []);
  // Closing the side chat's tab ends it, as in Claude Code: its fork is deleted.
  const setSide = (next: SideState | ((state: SideState) => SideState)) =>
    setSideState((state) => {
      const after = typeof next === 'function' ? next(state) : next;
      if (state.tabs.includes('side') && !after.tabs.includes('side')) sideChat.close();
      return after;
    });
  const view$ = useRef<HTMLElement>(null);
  // The side chat's tab, opened and in front, and the chat started (with a
  // question, asked): Cmd+;, the "+", or `/btw` and `/side` in the prompt box.
  const openSideChat = (question?: string, dictated?: string[]) => {
    setSideState((state) => withPane(state, 'side'));
    setSideShown(true);
    sideChat.start(question, dictated);
  };
  const openPane = (kind: PaneKind) => (kind === 'side' ? openSideChat() : setSide((state) => withPane(state, kind)));
  const opener = useRef(openSideChat);
  opener.current = openSideChat;
  // Cmd+. hides or shows the side panel and Shift+Cmd+D opens Changes in
  // it, as in Claude Code's desktop app; in split view, for the focused pane.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const pane = view$.current?.closest('.pane');
      if (pane && !pane.classList.contains('focused') && document.querySelectorAll('.pane').length > 1) return;
      if (e.metaKey && !e.shiftKey && !e.altKey && !e.ctrlKey && e.key === '.') {
        e.preventDefault();
        setSideShown((shown) => !shown);
      }
      if (e.metaKey && e.shiftKey && !e.altKey && !e.ctrlKey && e.key.toLowerCase() === 'd') {
        e.preventDefault();
        setSideState((state) => withPane(state, 'changes'));
        setSideShown(true);
      }
      // Shift+Cmd+B opens the Browser, as in Claude Code's desktop app.
      if (e.metaKey && e.shiftKey && !e.altKey && !e.ctrlKey && e.key.toLowerCase() === 'b') {
        e.preventDefault();
        setSideState((state) => withPane(state, 'browser'));
        setSideShown(true);
      }
      // Shift+Cmd+F opens Files, as in Claude Code's desktop app.
      if (e.metaKey && e.shiftKey && !e.altKey && !e.ctrlKey && e.key.toLowerCase() === 'f') {
        e.preventDefault();
        setSideState((state) => withPane(state, 'files'));
        setSideShown(true);
      }
      // Cmd+J opens the Terminal, as in Claude Code's desktop app.
      if (e.metaKey && !e.shiftKey && !e.altKey && !e.ctrlKey && e.key.toLowerCase() === 'j') {
        e.preventDefault();
        setSideState((state) => withPane(state, 'terminal'));
        setSideShown(true);
      }
      // Cmd+; opens the side chat, as in Claude Code's desktop app.
      if (e.metaKey && !e.shiftKey && !e.altKey && !e.ctrlKey && e.key === ';') {
        e.preventDefault();
        opener.current();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);
  // A change clicked in the conversation: Changes, at that file.
  const [focus, setFocus] = useState<{ path: string; n: number } | null>(null);
  const showChange = useCallback((path: string | null) => {
    setSideState((state) => withPane(state, 'changes'));
    setSideShown(true);
    if (path) setFocus((f) => ({ path, n: (f?.n ?? 0) + 1 }));
  }, []);
  const showChanges = () => {
    setSideState((state) => withPane(state, 'changes'));
    setSideShown(true);
  };
  const [error, setError] = useState<string | null>(null);
  const thread = selected.thread;
  const firstPrompt = transcript?.turns.flatMap((turn) => turn.items).find((item) => item.type === 'userMessage');
  const prompted = firstPrompt?.type === 'userMessage' ? textIn(firstPrompt.content) : '';
  const name = title({
    name: listed?.name ?? thread?.name,
    preview: listed?.preview || thread?.preview || prompted || '',
  });
  const folder = thread?.cwd ?? listed?.cwd ?? null;
  const about = { folder, projectId: (listed ? listed.projectId : thread?.projectId) ?? null };
  // Everything the working tree changes, for Changes: an open thread in a
  // repository only (its `gitInfo` says so).
  const working = useWorkingTree(selected.id, Boolean(thread?.gitInfo) && !archived, transcript, diffs);
  // Its background work, kept whether the pane is open or not.
  useBackgroundTracking(selected.id, Boolean(thread) && !archived);
  // Plan and Background tasks are offered once there is something to show, as in Claude.
  const tasks = useTasks(selected.id);
  // The blocking sub-agents running, listed with the background work, as
  // Claude Code's tasks pane lists a thread's sub-agents.
  useEffect(() => {
    if (!transcript) return;
    updateBlocking(
      selected.id,
      runningAgents(transcript).map(({ call: agent, threadId }): Task => {
        const args = (agent.arguments ?? {}) as { agent_name?: string; prompt?: string };
        const prompt = args.prompt ?? '';
        return {
          id: agent.id,
          title: `${args.agent_name ?? 'agent'}: ${prompt.split('\n')[0]}`,
          kind: 'agent',
          detail: prompt,
          agentName: args.agent_name,
          startedAt: agent.startedAtMs ?? Date.now(),
          threadId,
          blocking: true,
        };
      }),
    );
  }, [selected.id, transcript]);
  // The sub-agent open in its pane, from Background tasks.
  const openAgent = (task: Task) => updatePanel((p) => ({ ...p, agent: task, side: withPane(p.side, 'agent'), shown: true }));
  // A sub-agent that asks for an approval, from the card.
  const viewAgent = (threadId: string) => {
    const task = tasks.running.find((t) => t.kind === 'agent' && t.threadId === threadId);
    return task && (() => openAgent(task));
  };
  // A task picked in the Activity panel: an agent's thread in its pane, a
  // command open in Background tasks.
  const openTask = (task: Task | null) => {
    if (task?.kind === 'agent' && task.threadId) return openAgent(task);
    showTask(selected.id, task);
    updatePanel((p) => ({ ...p, side: withPane(p.side, 'background'), shown: true }));
  };
  const running = transcript ? runningTurn(transcript) : undefined;
  const newSince = useNewSince(selected.id, transcript && !archived ? transcript.turns : null);
  // The folder under the prompt box, with the Environment card's menu.
  const folderRow = environmentRows({ folder, gitInfo: null, vault: null, mac: window.koda.platform === 'darwin' })[0];
  // The prompts listed to rewind to are the turns' as they were: a turn
  // starting or going closes the list, so a pick takes out what it said.
  const turnCount = transcript?.turns.length ?? 0;
  useEffect(() => setRewinding(0), [running?.id, turnCount]);
  // The next-step box under the last turn, until another starts or it is closed.
  const [closedStep, setClosedStep] = useState<string | null>(null);
  const step = transcript && !archived && !running ? nextStep(transcript.turns) : null;
  // Plan mode's proposed plan, for the Plan pane, which opens once for each
  // new one, as the TUI asks Implement this plan? once it is proposed.
  const plan = transcript && !archived && !running ? proposedPlan(transcript.turns) : null;
  // Once for each, not each time the thread is shown again: the panel keeps which.
  useEffect(() => {
    if (!plan) return;
    updatePanel((p) => (p.plan === plan.turnId ? p : { ...p, plan: plan.turnId, side: withPane(p.side, 'plan'), shown: true }));
  }, [plan, updatePanel]);
  const shownStep = step && step.turnId !== closedStep ? step : null;
  const failed = (e: unknown) => setError(reason(e));
  /** Do something to the thread: what the last one said goes, and a failure says why. */
  const run = (action: Promise<unknown>) => {
    setError(null);
    return action.catch(failed);
  };
  // Said of a turn that has ended by now, it goes.
  useEffect(() => {
    if (!running) setError((now) => (now === COMPACT_LATER ? null : now));
  }, [running]);
  /**
   * Compact the thread: `/compact`, the thread's menu and the context meter.
   * Not while a turn runs, which the server would stop for it; Codex and
   * Claude Code hold a `/compact` until the turn ends. Resolves with why not.
   */
  const compact = async (): Promise<string | null> => {
    if (running) return COMPACT_LATER;
    return call('thread/compact/start', { threadId: selected.id }).then(
      () => null,
      (e: Error) => e.message,
    );
  };
  // The folder's instruction file, as Claude Code's Instructions shows its
  // `CLAUDE.md`, or null. What the thread opened with, until the folder has
  // been asked: again after each turn, which may have written one, and a save.
  const [instructionsSaved, setInstructionsSaved] = useState(0);
  const [foundFile, setFoundFile] = useState<string | null | undefined>(undefined);
  const opened = Boolean(thread) && !archived;
  useEffect(() => {
    if (!opened || running) return;
    let live = true;
    window.koda.instructions({ threadId: selected.id, scope: 'folder' }).then(
      ({ file, text, readOnly }) => live && setFoundFile(text !== null || readOnly ? file : null),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [selected.id, opened, running?.id, instructionsSaved]);
  const instructionFile = foundFile === undefined ? folderInstructionFile(thread?.instructionSources, folder) : foundFile;
  const openInFiles = useCallback((file: string, heading?: string | null) => {
    setFilesOpen({ path: file, heading, at: Date.now() });
    setSideState((state) => withPane(state, 'files'));
    setSideShown(true);
  }, [setSideState, setSideShown]);
  // A file path clicked in the conversation opens in Files, as in Claude
  // Code's desktop app.
  const openFile = useMemo(
    () => ({ open: openInFiles, folder, exists: (path: string) => window.koda.fileExists({ threadId: selected.id, path }) }),
    // Asked again once a turn ends: a file named before it was made is there then.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [openInFiles, folder, selected.id, running?.id],
  );
  /** Files, where it is: it opens the file of the comment being edited itself. */
  const showCommented = () => {
    const popped = poppedWindow(selected.id, 'files');
    if (popped) return popped.view.focus();
    setSideState((state) => withPane(state, 'files'));
    setSideShown(true);
  };
  /** `/init`'s prompt, the TUI's words; null, or why it couldn't start. */
  // Code reviews' cards and their walk through Changes, as Claude Code's:
  // the findings dismissed (kept by review), and the review being walked.
  const [dismissed, setDismissed] = useState<Record<string, number[]>>({});
  const dismissedOf = useCallback(
    (itemId: string) => new Set(dismissed[itemId] ?? loadDismissed(localStorage, itemId)),
    [dismissed],
  );
  const [walking, setWalking] = useState<{ itemId: string; findings: Finding[]; at: number } | null>(null);
  useEffect(() => setWalking(null), [selected.id]);
  const fix = (findings: Finding[]) =>
    void sendText(selected.id, transcript ?? null, fixMessage(findings, folder)).catch(failed);
  const reviewActions = useMemo<ReviewActions | null>(
    () =>
      archived
        ? null
        : {
            cwd: folder,
            dismissed: dismissedOf,
            walk: (itemId, text) => {
              const findings = parseReview(text).findings;
              const gone = dismissedOf(itemId);
              const first = findings.find((f) => !gone.has(f.index)) ?? findings[0];
              if (!first) return;
              setWalking({ itemId, findings, at: first.index });
              showChanges();
            },
            apply: (itemId, text) => {
              const gone = dismissedOf(itemId);
              const open = parseReview(text).findings.filter((f) => !gone.has(f.index));
              if (open.length) fix(open);
            },
          },
    // `fix` and `showChanges` are this render's; what they use is listed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [archived, folder, dismissedOf, selected.id, transcript],
  );
  const walk: Walk | null = walking && {
    findings: walking.findings,
    dismissed: dismissedOf(walking.itemId),
    at: walking.at,
    onStep: (at) => setWalking((w) => (w ? { ...w, at } : w)),
    onFix: (finding) => fix([finding]),
    onDismiss: (finding) => {
      const now = [...dismissedOf(walking.itemId), finding.index];
      saveDismissed(localStorage, walking.itemId, now);
      setDismissed((d) => ({ ...d, [walking.itemId]: now }));
      // On to the next finding still open, as stepping through them goes.
      const next = walking.findings.find((f) => f.index > finding.index && !now.includes(f.index));
      if (next) setWalking((w) => (w ? { ...w, at: next.index } : w));
    },
    onClose: () => setWalking(null),
  };

  const startInit = () => call('turn/start', { threadId: selected.id, input: [{ type: 'text', text: INIT_PROMPT }] });
  /** `/diff commit`, as the TUI's: the model drafts a commit message for the uncommitted changes. */
  const startCommitMessage = () =>
    call('turn/start', {
      threadId: selected.id,
      input: [
        {
          type: 'text',
          text:
            'Write a conventional commit message for the uncommitted changes (read them with `git diff` and `git diff --cached`). ' +
            'Use the format: type: description\n\nInclude a body with bullet points for each logical change. Don\'t commit.',
        },
      ],
    });
  const draftInstructions = (): string | null => {
    if (running) return 'A turn is running: draft the instructions when it ends.';
    void startInit().catch(failed);
    return null;
  };
  const unarchive = () => void run(call('thread/unarchive', { threadId: selected.id }));

  // What can be done with the thread, behind the caret beside its title.
  const menu: Entry[] = [
    { type: 'item', id: 'rename', label: 'Rename', onPick: () => setRenaming(listed?.name ?? thread?.name ?? '') },
    {
      type: 'item',
      id: 'fork',
      label: 'Fork',
      description: 'A copy to go on in, leaving this one as it is',
      onPick: () => void run(call('thread/fork', { threadId: selected.id }).then((answer) => onOpen(answer.thread))),
    },
    { type: 'separator' },
    {
      type: 'submenu',
      id: 'view',
      label: 'Transcript view',
      detail: VIEW_NAMES[view],
      entries: VIEWS.map((v): Entry => ({ type: 'item', id: v, label: VIEW_NAMES[v], checked: v === view, onPick: () => onView(v) })),
    },
    {
      type: 'item',
      id: 'compact',
      label: 'Compact',
      description: 'Summarize the conversation so far, to free context',
      disabled: archived,
      onPick: () => void compact().then(setError),
    },
    { type: 'separator' },
    archived
      ? { type: 'item', id: 'unarchive', label: 'Unarchive', onPick: unarchive }
      : {
          type: 'item',
          id: 'archive',
          label: 'Archive',
          description: 'Put it away; a running turn stops',
          // Through the main process: a worktree with changes asks first.
          onPick: () => void run(window.koda.archiveThread(selected.id)),
        },
    { type: 'item', id: 'delete', label: 'Delete', danger: true, onPick: () => void run(window.koda.deleteThread(selected.id)) },
  ];

  // The Activity panel, as Claude Code's: with the side panel closed, a
  // column beside the conversation whenever its setting is on; with the side
  // panel open, a card over the conversation's top right that only its button
  // shows, closed again each time the side panel opens or closes. The
  // window's width never brings either back.
  const [floatOpen, setFloatOpen] = useState(false);
  useEffect(() => setFloatOpen(false), [sideShown]);
  const floatingDetails = sideShown && Boolean(transcript);
  const detailsPressed = floatingDetails ? floatOpen : detailsShown;
  const toggleDetails = () => (floatingDetails ? setFloatOpen((open) => !open) : onDetails(!detailsShown));
  const showDetails = () => (floatingDetails ? setFloatOpen(true) : onDetails(true));
  const details = (floating: boolean) =>
    (floating ? floatOpen : detailsShown) &&
    controls && (
      <ThreadDetails
        threadId={selected.id}
        folder={folder}
        gitInfo={thread?.gitInfo ?? null}
        transcript={transcript}
        diffs={diffs}
        working={working}
        onChanges={showChanges}
        onTask={openTask}
        archived={archived}
        floating={floating}
        instructionFile={instructionFile}
        onInstructions={() => setInstructionsOpen(true)}
        onMcpServer={(server) => setMcpOpen({ server })}
      />
    );

  /** Start a turn with the words that followed `/plan`, once in Plan mode, the comments that wait ahead of them. */
  const startPlan = async (words: string, comments: Comment[], dictated: string[]) => {
    const id = selected.id;
    await window.koda.setMode(id, 'plan');
    if (!words) return;
    const said = commentInput(await placed(comments, (file) => fileText(id, file)));
    await call('turn/start', { threadId: id, input: [...said, ...marked(promptParts(words), dictated)] });
  };
  const planWith = async (words: string) => {
    const id = selected.id;
    // Those there are as the command is sent, not one begun since.
    const comments = words ? takeComments(id) : [];
    const { dictated } = draftOf(id);
    try {
      await startPlan(words, comments, dictated);
    } catch (e) {
      // All back in the box, the command to try again.
      if (words) editDraft(id, (d) => ({ ...d, text: withDropped([`/plan ${words}`], d.text), dictated: [...dictated, ...d.dictated], comments: [...comments, ...d.comments] }));
      throw e;
    }
  };
  /**
   * Run a command queued during a turn (`waitsForTurn`), with the comments it
   * was queued with. Resolves once its own turn has started; rejects with why
   * it couldn't.
   */
  const runQueued = async (command: Command, args: string, comments: Comment[], dictated: string[]): Promise<void> => {
    const id = selected.id;
    if (command.name === 'compact') await call('thread/compact/start', { threadId: id });
    else if (command.name === 'review') await window.koda.startReview(id, args);
    else if (command.name === 'plan') await startPlan(args, comments, dictated);
    else if (command.name === 'diff') await startCommitMessage();
    else if (instructionFile) throw new Error(`${instructionFile} already exists; /init leaves it as it is.`);
    else await startInit();
  };
  /**
   * A command typed at the start of the prompt, as the TUI's does it, or by
   * opening the control the app has for it, as Claude's app runs its own.
   * Returns why it couldn't run, or null.
   */
  const runCommand = (command: Command, args: string): string | null => {
    const id = selected.id;
    const shown = (p: Promise<unknown>) => void p.catch(failed);
    switch (command.name) {
      case 'side':
        // As Claude Code's `/btw` and Codex's `/side`: with a question, it is asked there.
        openSideChat(args || undefined, draftOf(id).dictated);
        return null;
      case 'model':
        // `/model <name>`, as Claude Code's: that model for the thread, and
        // the default for new ones, as the model menu saves it.
        if (args && command.name === 'model') {
          const provider = controls?.settings?.modelProvider;
          shown(
            call('thread/settings/update', { threadId: id, model: args }).then(() =>
              provider ? window.koda.saveDefaultModel({ provider, model: args }) : null,
            ),
          );
          return null;
        }
      // falls through: alone, it opens the menu.
      case 'provider': {
        // The model menu, whose "More models" lists the other providers'.
        const button = view$.current?.querySelector<HTMLButtonElement>('.composer-foot button[aria-label="Model"]');
        if (!button) return 'The model menu shows once the thread is open.';
        button.click();
        return null;
      }
      case 'plan':
        shown(planWith(args));
        return null;
      case 'compact':
        if (running) return COMPACT_LATER;
        void compact().then(setError);
        return null;
      case 'rewind': {
        // As the TUI's: `/rewind N` takes the last N turns out; alone, it
        // opens the picker.
        if (running) return "A turn is running: stop it before rewinding.";
        const turns = transcript?.turns ?? [];
        if (!args) {
          if (!rewindChoices(turns).length) return 'No prompt in this thread to rewind to.';
          setRewinding((asked) => asked + 1);
          return null;
        }
        const target = rewindTarget(turns, args);
        if (typeof target === 'string') return target;
        shown(rewind(target));
        return null;
      }
      case 'memory':
        // The folder's instruction file, to edit, as Claude Code's /memory
        // opens its memory file.
        if (args) return '/memory takes no arguments.';
        if (!folder) return 'This thread has no folder.';
        setInstructionsOpen(true);
        return null;
      case 'agents':
        // The sub-agents the model can call, as Claude Code's /agents.
        setAgentsOpen(true);
        return null;
      case 'resume': {
        // Alone, the sidebar's search, where any thread can be found.
        if (!args) {
          appAction('search');
          return null;
        }
        shown(resume(args, onResume));
        return null;
      }
      case 'init':
        // As the TUI's: an instruction file there already is left as it is.
        if (instructionFile) return `${instructionFile} already exists; /init leaves it as it is.`;
        return draftInstructions();
      case 'rename':
        if (args) shown(call('thread/name/set', { threadId: id, name: args }));
        else setRenaming(listed?.name ?? thread?.name ?? '');
        return null;
      case 'fork':
        shown(call('thread/fork', { threadId: id }).then((answer) => onOpen(answer.thread)));
        return null;
      case 'archive':
        shown(window.koda.archiveThread(id));
        return null;
      case 'diff':
        // `/diff commit`, as the TUI's: the model drafts a commit message for
        // the uncommitted changes; alone, the Changes pane.
        if (args === 'commit') {
          if (running) return 'A turn is running: ask when it ends.';
          shown(startCommitMessage());
          return null;
        }
        if (args) return 'Use /diff or /diff commit.';
        showChanges();
        return null;
      case 'review':
        // As the TUI's: the changes, or the branch, commit or instructions named.
        if (running) return 'A turn is running: review when it ends.';
        shown(window.koda.startReview(id, args));
        return null;
      case 'mcp':
        // As Claude Code's app: the MCP servers dialog. `reconnect` reloads
        // them at once, as the TUI's; `verbose` opens every server's details.
        if (args === 'reconnect') {
          shown(call('config/mcpServer/reload', {}));
          return null;
        }
        if (args && args !== 'verbose') return 'Use /mcp, /mcp verbose or /mcp reconnect.';
        setMcpOpen({ verbose: args === 'verbose' });
        return null;
      case 'context':
        setContextOpen(true);
        return null;
      case 'status':
        showDetails();
        return null;
      case 'goal': {
        const [word, ...rest] = args.split(/\s+/);
        if (!args) {
          // Alone, it shows the goal, as Claude Code's `/goal` does.
          if (!controls?.goal || controls.goal.status === 'complete') return 'No goal is set. `/goal <condition>` sets one.';
          window.dispatchEvent(new CustomEvent(SHOW_GOAL, { detail: id }));
        } else if (word === 'pause' && !rest.length) shown(call('thread/goal/set', { threadId: id, status: 'paused' }));
        else if (word === 'resume' && !rest.length) shown(call('thread/goal/set', { threadId: id, status: 'active' }));
        else if (word === 'clear' && !rest.length) shown(call('thread/goal/clear', { threadId: id }));
        else if (word === 'budget') {
          // As the TUI's: `/goal budget 200k`, or `off`.
          const given = rest.join(' ');
          const tokens = given === 'off' ? null : parseTokens(given);
          if (given !== 'off' && tokens === null) return 'Give the budget in tokens, such as 200000 or 200k, or `off`.';
          shown(call('thread/goal/set', { threadId: id, tokenBudget: tokens }));
        } else shown(call('thread/goal/set', { threadId: id, objective: args }));
        return null;
      }
      case 'copy': {
        // `/copy 2` is the reply before the last, as the TUI's.
        const back = args ? Number(args) : 1;
        if (!Number.isInteger(back) || back < 1) return 'Give /copy a number: /copy 2 copies the reply before the last.';
        const reply = transcript?.turns
          .flatMap((turn) => turn.items)
          .filter((item) => item.type === 'agentMessage')
          .at(-back);
        if (reply?.type !== 'agentMessage' || !reply.text) return back === 1 ? 'Koda has no reply to copy yet.' : `Koda has no reply ${back} back.`;
        shown(navigator.clipboard.writeText(reply.text));
        return null;
      }
      case 'stop':
        shown(call('thread/backgroundTerminals/clean', { threadId: id }));
        return null;
      case 'verbose':
        // `on` and `off` set it, as the TUI's; alone, it switches.
        if (args && args !== 'on' && args !== 'off') return 'Use /verbose, /verbose on or /verbose off.';
        onView(args === 'on' || (!args && view !== 'verbose') ? 'verbose' : 'normal');
        return null;
      case 'schedule':
        appAction('scheduled');
        return null;
      case 'new':
        appAction('new');
        return null;
      case 'key':
        // Settings' API keys, as the TUI's `/key` sets them.
        appAction('keys');
        return null;
      default:
        return `/${command.name} isn't available in the app yet.`;
    }
  };

  return (
    <main className="thread-view" data-testid="thread-view" data-view={view} ref={view$}>
      {agentsOpen && <AgentsDialog threadId={selected.id} onClose={() => setAgentsOpen(false)} />}
      {mcpOpen && (
        <McpDialog
          threadId={selected.id}
          startup={transcript?.mcp}
          verbose={mcpOpen.verbose}
          server={mcpOpen.server}
          onClose={() => setMcpOpen(null)}
        />
      )}
      {instructionsOpen && folder && (
        <InstructionsDialog
          threadId={selected.id}
          folder={folder}
          onDraft={draftInstructions}
          onSaved={() => setInstructionsSaved((n) => n + 1)}
          onClose={() => setInstructionsOpen(false)}
        />
      )}
      <div className={sideShown && expanded && transcript ? 'thread-split side-expanded' : 'thread-split'}>
        {/* The title bar spans the conversation (and the details beside it)
            only: the side panel runs the window's full height beside it, its
            tab row level with the title, as in Claude Code. */}
        <div className="thread-main">
          <header className="thread-header">
            <div className="heading">
              <div className="title-row">
                {renaming === null ? (
                  // The title alone, as Claude Code's: the folder is the
                  // sidebar group's and the Environment card's, and the full
                  // path is here on hover.
                  <h1
                    title={folder ? `${folder}\nClick to rename` : 'Click to rename'}
                    onClick={() => setRenaming(listed?.name ?? thread?.name ?? '')}
                  >
                    {name}
                  </h1>
                ) : (
                  <input
                    className="rename"
                    aria-label="Thread name"
                    autoFocus
                    maxLength={100}
                    value={renaming}
                    onChange={(e) => setRenaming(e.target.value)}
                    onBlur={() => setRenaming(null)}
                    onKeyDown={(e) => {
                      if (e.key === 'Escape') setRenaming(null);
                      if (e.key === 'Enter' && renaming.trim() && !e.nativeEvent.isComposing) {
                        void run(call('thread/name/set', { threadId: selected.id, name: renaming.trim() })).finally(() => setRenaming(null));
                      }
                    }}
                  />
                )}
                <MenuButton label="Thread menu" entries={menu} className="icon-button">
                  <ChevronDownIcon />
                </MenuButton>
              </div>
            </div>
            <button
              className="icon-button"
              aria-label="Activity panel"
              title="Activity panel"
              aria-pressed={detailsPressed}
              onClick={toggleDetails}
            >
              <ListIcon />
            </button>
            {/* Open, the side panel has its own Hide at the end of its tab row,
                as Claude Code's: the button moves there with it. */}
            {!(sideShown && transcript) && (
              <button
                className="icon-button"
                aria-label="Side panel"
                title="Show side panel (⌘.)"
                aria-pressed={false}
                disabled={!transcript}
                onClick={() => setSideShown(true)}
              >
                <PanelIcon />
              </button>
            )}
            {onClose && (
              <button className="close-pane icon-button" aria-label="Close pane" onClick={onClose}>
                <CloseIcon />
              </button>
            )}
          </header>
          {(selected.error || error) && <p className="problem">{selected.error ?? error}</p>}
          {!thread && !selected.error && <p className="detail">Opening…</p>}
          <div className="thread-body">
        <div className="conversation-column">
          <div className="transcript-area">
            {floatingDetails && details(true)}
            {transcript && (
              <OpenFile.Provider value={openFile}>
              <ShowChange.Provider value={showChange}>
                <CodeReview.Provider value={reviewActions}>
                <Conversation
                  transcript={transcript}
                  view={view}
                  at={at}
                  newSince={newSince}
                  commentBox={archived ? null : selected.id}
                  after={
                    shownStep && <NextStepBox threadId={selected.id} step={shownStep} onClose={() => setClosedStep(shownStep.turnId)} />
                  }
                />
                </CodeReview.Provider>
              </ShowChange.Provider>
              </OpenFile.Provider>
            )}
          </div>
          {archived ? (
            <div className="bottom">
              <div className="archived-bar" data-testid="archived-bar">
                <span>This thread is archived.</span>
                <button onClick={unarchive}>Unarchive</button>
              </div>
            </div>
          ) : (
          <div className="bottom">
            {controls && <GoalIndicator threadId={selected.id} goal={controls.goal} lastCheck={lastGoalCheck(transcript)} />}
            {controls && <PlanPanel controls={controls} shown={planShown} />}
            {rewinding > 0 && (
              <RewindPicker key={rewinding} turns={transcript?.turns ?? NO_TURNS} onRewind={rewind} onClose={() => setRewinding(0)} />
            )}
            <OpenFile.Provider value={openFile}>
              <Requests requests={requests} onAnswer={onAnswer} viewAgent={viewAgent} />
            </OpenFile.Provider>
            {/* What the turn waits for comes first. */}
            {requests.length === 0 && <HeldBack threadId={selected.id} commands={transcript?.heldBack ?? NONE_HELD} runningTurn={running?.id} />}
            <Composer
              threadId={selected.id}
              running={running}
              turns={transcript?.turns ?? NO_TURNS}
              ready={Boolean(thread)}
              failed={Boolean(selected.error) && !thread}
              waiting={requests[0]?.method ?? null}
              messageWaits={answeredByUserOnly(requests[0])}
              beforeCall={requests[0] !== undefined && asksBeforeCall(requests[0])}
              cardAbove={requests.length === 0 && Boolean(transcript?.heldBack?.length)}
              folder={folder}
              about={about}
              commands={COMMANDS}
              onCommand={runCommand}
              onQueuedCommand={runQueued}
              refill={refill}
              onCommentedFile={showCommented}
              onText={closeRewind}
              suggestion={suggestedPrompt(transcript)}
              footLeft={
                folderRow && (
                  <FolderMenu row={folderRow} threadId={selected.id} up onError={setError}>
                    <FolderIcon size={16} />
                    <span className="foot-folder" data-testid="foot-folder">
                      {folderRow.name}
                    </span>
                  </FolderMenu>
                )
              }
              foot={
                controls && (
                  <ThreadControls
                    threadId={selected.id}
                    controls={controls}
                    folder={folder}
                    onOpen={onOpen}
                    onError={setError}
                  >
                    <ContextMeter
                      threadId={selected.id}
                      folder={folder}
                      controls={controls}
                      transcript={transcript}
                      onCompact={compact}
                      open={contextOpen}
                      onOpen={setContextOpen}
                    />
                  </ThreadControls>
                )
              }
            />
          </div>
          )}
        </div>
            {!floatingDetails && details(false)}
          </div>
        </div>
        {/* Hidden, the panel stays drawn while any pane is open, its panes
            out of sight but alive: unmounting them closed the Terminal's
            shell, the Browser's page, the side chat's draft and Changes'
            comments, where Claude Code's panes keep theirs until the panel
            comes back. */}
        {(sideShown || side.tabs.length > 0) && transcript && (
          <SidePanel
            collapsed={!sideShown}
            threadId={selected.id}
            title={name}
            state={side}
            // Expand on a minimized pane, Dock on a popped-out one or closing
            // its window brings the hidden panel back with it (`sidePanels.ts`).
            onState={setSide}
            onOpen={openPane}
            expanded={expanded}
            onExpand={setExpanded}
            onHide={() => setSideShown(false)}
            shown={{
              plan: Boolean(transcript && proposedPlan(transcript.turns)) || Boolean(controls?.plan?.length),
              background: tasks.running.length + tasks.finished.length > 0,
            }}
            actions={(kind) => (kind === 'background' ? <ClearFinished threadId={selected.id} /> : (paneActions[kind] ?? null))}
            render={(kind) =>
              kind === 'browser' ? (
                <BrowserPane key={selected.id} threadId={selected.id} folder={folder} />
              ) : kind === 'files' ? (
                <FilesPane key={selected.id} threadId={selected.id} openPath={filesOpen} comments={!archived} />
              ) : kind === 'terminal' ? (
                <TerminalPane key={selected.id} threadId={selected.id} onActions={terminalActions} />
              ) : kind === 'side' ? (
                <SideChatPane chat={sideChat} view={view} requests={sideRequests} onAnswer={onAnswer} about={about} />
              ) : kind === 'changes' ? (
                <ReviewPanel
                  key={selected.id}
                  focus={focus}
                  walk={walk}
                  threadId={selected.id}
                  cwd={folder}
                  transcript={transcript}
                  diffs={diffs}
                  working={working}
                />
              ) : kind === 'plan' ? (
                <PlanPane threadId={selected.id} controls={controls} plan={plan} />
              ) : kind === 'agent' ? (
                agentTask?.threadId ? (
                  <SubAgentPane key={agentTask.threadId} task={agentTask} view={view} />
                ) : (
                  <p className="review-empty">Open a sub-agent from Background tasks.</p>
                )
              ) : (
                <BackgroundTasks threadId={selected.id} onOpenAgent={openAgent} />
              )
            }
          />
        )}
      </div>
    </main>
  );
}
