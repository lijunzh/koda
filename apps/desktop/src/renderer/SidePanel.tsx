// The side panel, beside the conversation, as Claude Code's desktop app has
// it (from Lijun's screenshots, 2026-11-29): the panes a session has open,
// as tabs, the one in front outlined and each closed from a button that
// shows on hover; a "+" that lists every pane with its shortcut, Claude's
// separator before the side chat; and at the right, what the pane in front
// offers (Background tasks clears what finished), then Expand, which gives
// the panel the session's width, and Hide. With none open it lists what can
// be opened. Every open pane stays drawn, the ones behind hidden, so a
// shell or a side chat goes on while another tab is in front. Koda's
// panes, in Claude's order: Changes, Browser, Files, Terminal; Side chat,
// Background tasks, Plan.
import type { ReactNode } from 'react';
import {
  ChangesIcon,
  ChatIcon,
  CloseIcon,
  CollapseIcon,
  ExpandIcon,
  FolderIcon,
  GlobeIcon,
  ListIcon,
  PanelIcon,
  PlusIcon,
  TasksIcon,
  TerminalIcon,
} from './Icons';
import { type Entry, MenuButton } from './Menu';

export type PaneKind = 'changes' | 'browser' | 'files' | 'terminal' | 'side' | 'background' | 'plan' | 'agent';

export const PANES: Array<{ kind: PaneKind; label: string; keys: string; icon: ReactNode; group: number }> = [
  { kind: 'changes', label: 'Changes', keys: '⇧⌘D', icon: <ChangesIcon />, group: 0 },
  { kind: 'browser', label: 'Browser', keys: '⇧⌘B', icon: <GlobeIcon />, group: 0 },
  { kind: 'files', label: 'Files', keys: '⇧⌘F', icon: <FolderIcon />, group: 0 },
  { kind: 'terminal', label: 'Terminal', keys: '⌘J', icon: <TerminalIcon />, group: 0 },
  { kind: 'side', label: 'Side chat', keys: '⌘;', icon: <ChatIcon />, group: 1 },
  { kind: 'background', label: 'Background tasks', keys: '', icon: <TasksIcon />, group: 1 },
  { kind: 'plan', label: 'Plan', keys: '', icon: <ListIcon />, group: 1 },
];

export interface SideState {
  /** The panes open, in the order they were opened. */
  tabs: PaneKind[];
  active: PaneKind | null;
}

/** The sub-agent pane: opened from Background tasks, so neither listed nor in the "+". */
const AGENT_PANE = { kind: 'agent' as PaneKind, label: 'Sub-agent', keys: '', icon: <TasksIcon />, group: 1 };

/** What a tab shows for `kind`. */
function paneOf(kind: PaneKind) {
  return PANES.find((p) => p.kind === kind) ?? AGENT_PANE;
}

/** Open `kind`, or go to it if it is open. */
export function withPane(state: SideState, kind: PaneKind): SideState {
  return { tabs: state.tabs.includes(kind) ? state.tabs : [...state.tabs, kind], active: kind };
}

/** Close `kind`; the tab before it takes its place in front. */
export function withoutPane(state: SideState, kind: PaneKind): SideState {
  const tabs = state.tabs.filter((t) => t !== kind);
  return { tabs, active: state.active === kind ? (tabs.at(-1) ?? null) : state.active };
}

/** The "+" menu: every pane, an open one included (it comes to the front), in Claude's groups. */
export function addEntries(onOpen: (kind: PaneKind) => void): Entry[] {
  const entries: Entry[] = [];
  PANES.forEach((p, i) => {
    if (i > 0 && PANES[i - 1].group !== p.group) entries.push({ type: 'separator' });
    entries.push({ type: 'item', id: p.kind, label: p.label, icon: p.icon, hint: p.keys || undefined, onPick: () => onOpen(p.kind) });
  });
  return entries;
}

interface Props {
  state: SideState;
  onState(state: SideState): void;
  /** Open a pane from the list or the "+" (the side chat starts as it opens). */
  onOpen(kind: PaneKind): void;
  /** Whether the panel has the session's width, the conversation set aside. */
  expanded: boolean;
  onExpand(expanded: boolean): void;
  /** Hide the panel (Cmd+.). */
  onHide(): void;
  /** What a pane shows. */
  render(kind: PaneKind): ReactNode;
  /** The buttons the pane in front offers, at the right of the tabs. */
  actions?(kind: PaneKind): ReactNode;
}

export function SidePanel({ state, onState, onOpen, expanded, onExpand, onHide, render, actions }: Props) {
  return (
    <aside className="side-panel" data-testid="side-panel" aria-label="Side panel">
      <div className="side-tabs">
        <div className="side-tab-list" role="tablist">
          {state.tabs.map((kind) => {
            const pane = paneOf(kind);
            return (
              <span key={kind} className={kind === state.active ? 'side-tab active' : 'side-tab'}>
                <button role="tab" aria-selected={kind === state.active} onClick={() => onState({ ...state, active: kind })}>
                  {pane.icon}
                  {pane.label}
                </button>
                <button className="tab-close" aria-label={`Close ${pane.label}`} onClick={() => onState(withoutPane(state, kind))}>
                  <CloseIcon />
                </button>
              </span>
            );
          })}
          <MenuButton label="Open a pane" entries={addEntries(onOpen)} className="icon-button">
            <PlusIcon />
          </MenuButton>
        </div>
        <div className="side-actions">
          {state.active && actions?.(state.active)}
          {state.tabs.length > 0 && (
            <button
              className="icon-button"
              aria-label={expanded ? 'Collapse side panel' : 'Expand side panel'}
              title={expanded ? 'Collapse' : 'Expand'}
              aria-pressed={expanded}
              onClick={() => onExpand(!expanded)}
            >
              {expanded ? <CollapseIcon /> : <ExpandIcon />}
            </button>
          )}
          <button className="icon-button" aria-label="Hide side panel" title="Hide side panel (⌘.)" onClick={onHide}>
            <PanelIcon />
          </button>
        </div>
      </div>
      {state.active ? (
        state.tabs.map((kind) => (
          <div key={kind} className="side-body" role="tabpanel" hidden={kind !== state.active}>
            {render(kind)}
          </div>
        ))
      ) : (
        // Nothing open: what can be, as Claude Code lists its panes.
        <div className="side-empty">
          <div className="side-menu">
            {PANES.map((p) => (
              <button key={p.kind} onClick={() => onOpen(p.kind)}>
                {p.icon}
                <span className="menu-label">{p.label}</span>
                <span className="menu-hint">{p.keys}</span>
              </button>
            ))}
          </div>
        </div>
      )}
    </aside>
  );
}
