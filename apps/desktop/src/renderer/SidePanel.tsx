// The side panel, beside the conversation, as Claude Code's desktop app has
// it (as of 2026-11-29): the panes a thread has open,
// as tabs, the one in front outlined and each closed from a button that
// shows on hover; a "+" that lists every pane with its shortcut, Claude's
// separator before the side chat; and at the right, what the pane in front
// offers (Background tasks clears what finished), then Expand, which gives
// the panel the thread's width, and Hide. With none open it lists what can
// be opened. Every open pane stays drawn, the ones behind hidden, so a
// shell or a side chat goes on while another tab is in front. Koda's
// panes, in Claude's order: Changes, Browser, Files, Terminal; Side chat,
// Background tasks, Plan. What the panel holds is its thread's, kept while
// another thread is on screen (`sidePanels.ts`).
import { type PointerEvent, type ReactNode, type RefObject, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import {
  ChangesIcon,
  ChatIcon,
  CloseIcon,
  CollapseIcon,
  ExpandIcon,
  FolderIcon,
  GlobeIcon,
  ListIcon,
  MinimizeIcon,
  PopOutIcon,
  DockIcon,
  PanelIcon,
  PlusIcon,
  TasksIcon,
  TerminalIcon,
} from './Icons';
import { type Entry, MenuButton } from './Menu';
import { openPaneWindow, type PaneWindow, paneWindowName } from './paneWindow';
import { useDictationEndsIn } from './PromptDictation';
import { KEPT_POPPED, keepPoppedWindow, poppedWindow, poppedWindowClosed } from './sidePanels';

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
  /** The panes open, in the tab row's order: opened last at the end, or where a drag put it. */
  tabs: PaneKind[];
  active: PaneKind | null;
  /** A pane kept small in a corner of the conversation (Minimize), out of the tab row. */
  minimized?: Minimized | null;
  /** The panes in windows of their own (Pop out), out of the tab row. */
  popped?: PaneKind[];
}

/** The corners of the conversation a minimized pane may sit in. */
export type Corner = 'top-left' | 'top-right' | 'bottom-left' | 'bottom-right';

export interface Minimized {
  kind: PaneKind;
  corner: Corner;
  /** Its size in pixels, as the corner nearest the conversation's middle was dragged. */
  width: number;
  height: number;
}

/** The panes Minimize keeps small, as in Claude Code: the Terminal, the Browser and a side chat. */
export const MINIMIZABLE: readonly PaneKind[] = ['terminal', 'browser', 'side'];

/** A minimized pane's size at first, and the least it may be. */
export const MINIMIZED_SIZE = { width: 380, height: 240 };
export const MINIMIZED_LEAST = { width: 240, height: 140 };

/** The panes Pop out puts in a window of their own, as Claude Code's diff and terminal. */
export const POPPABLE: readonly PaneKind[] = ['changes', 'files', 'terminal'];

/** The tabs the row shows: the open panes but the minimized one and those popped out. */
export function shownTabs(state: SideState): PaneKind[] {
  return state.tabs.filter((t) => t !== state.minimized?.kind && !state.popped?.includes(t));
}

/** Put `kind` in a window of its own; the tab before it comes to the front. */
export function poppedPane(state: SideState, kind: PaneKind): SideState {
  if (!state.tabs.includes(kind) || !POPPABLE.includes(kind) || state.popped?.includes(kind)) return state;
  const next = { ...state, popped: [...(state.popped ?? []), kind] };
  const shown = shownTabs(next);
  return { ...next, active: state.active === kind ? (shown.at(-1) ?? null) : state.active };
}

/** Dock a popped-out pane back in the panel, in front. */
export function dockedPane(state: SideState, kind: PaneKind): SideState {
  if (!state.popped?.includes(kind)) return state;
  return { ...state, popped: state.popped.filter((k) => k !== kind), active: kind };
}

/** The sub-agent pane: opened from Background tasks, so neither listed nor in the "+". */
const AGENT_PANE = { kind: 'agent' as PaneKind, label: 'Sub-agent', keys: '', icon: <TasksIcon />, group: 1 };

/** What a tab shows for `kind`. */
function paneOf(kind: PaneKind) {
  return PANES.find((p) => p.kind === kind) ?? AGENT_PANE;
}

/** Open `kind`, or go to it if it is open (a minimized one comes back to the panel). */
export function withPane(state: SideState, kind: PaneKind): SideState {
  return {
    tabs: state.tabs.includes(kind) ? state.tabs : [...state.tabs, kind],
    active: kind,
    minimized: state.minimized?.kind === kind ? null : state.minimized,
    popped: state.popped?.filter((k) => k !== kind),
  };
}

/** Close `kind`; the tab before it takes its place in front. */
export function withoutPane(state: SideState, kind: PaneKind): SideState {
  const tabs = state.tabs.filter((t) => t !== kind);
  const minimized = state.minimized?.kind === kind ? null : state.minimized;
  const popped = state.popped?.filter((k) => k !== kind);
  const shown = tabs.filter((t) => t !== minimized?.kind && !popped?.includes(t));
  return { tabs, active: state.active === kind ? (shown.at(-1) ?? null) : state.active, minimized, popped };
}

/** Move tab `kind` to where tab `to` is, as a drag of its tab drops it there. */
export function movedPane(state: SideState, kind: PaneKind, to: PaneKind): SideState {
  const from = state.tabs.indexOf(kind);
  const at = state.tabs.indexOf(to);
  if (from < 0 || at < 0 || from === at) return state;
  const tabs = state.tabs.filter((t) => t !== kind);
  tabs.splice(at, 0, kind);
  return { ...state, tabs };
}

/**
 * Keep `kind` small in a corner of the conversation, as Claude Code's
 * Minimize does; the pane minimized before goes back to the tab row.
 */
export function minimizedPane(state: SideState, kind: PaneKind): SideState {
  if (!state.tabs.includes(kind) || !MINIMIZABLE.includes(kind)) return state;
  const shown = state.tabs.filter((t) => t !== kind && !state.popped?.includes(t));
  return {
    ...state,
    active: state.active === kind ? (shown.at(-1) ?? null) : state.active,
    minimized: { kind, corner: state.minimized?.corner ?? 'bottom-right', ...MINIMIZED_SIZE },
  };
}

/** The corner nearest a point, for a minimized pane dropped there. */
export function nearestCorner(x: number, y: number, box: { left: number; top: number; width: number; height: number }): Corner {
  const right = x > box.left + box.width / 2;
  const bottom = y > box.top + box.height / 2;
  return `${bottom ? 'bottom' : 'top'}-${right ? 'right' : 'left'}`;
}

/** The side panel's width: what a drag of its edge left, kept from one run to the next. */
const WIDTH_KEY = 'koda.sidePanelWidth';
export const SIDE_LEAST = 340;

export function savedWidth(storage: Pick<Storage, 'getItem'>): number | null {
  const n = Number(storage.getItem(WIDTH_KEY));
  return Number.isFinite(n) && n >= SIDE_LEAST ? Math.round(n) : null;
}

export function saveWidth(storage: Pick<Storage, 'setItem' | 'removeItem'>, width: number | null): void {
  if (width === null) storage.removeItem(WIDTH_KEY);
  else storage.setItem(WIDTH_KEY, String(Math.round(width)));
}

/** What the thread has to show in the panes Claude offers only then. */
export interface Shown {
  plan: boolean;
  background: boolean;
}
const EVERYTHING: Shown = { plan: true, background: true };

/**
 * The panes to offer: as Claude Code's, Plan and Background tasks only once
 * the thread has something to show in them ("To open Background tasks or
 * Plan, select it from the side panel or the ⋮ menu once the session has
 * something to show in it", its desktop docs). An open one stays open.
 */
export function offeredPanes(shown: Shown = EVERYTHING): typeof PANES {
  return PANES.filter((p) => (p.kind === 'plan' ? shown.plan : p.kind === 'background' ? shown.background : true));
}

/** The "+" menu: the panes offered, an open one included (it comes to the front), in Claude's groups. */
export function addEntries(onOpen: (kind: PaneKind) => void, shown: Shown = EVERYTHING): Entry[] {
  const entries: Entry[] = [];
  const panes = offeredPanes(shown);
  panes.forEach((p, i) => {
    if (i > 0 && panes[i - 1].group !== p.group) entries.push({ type: 'separator' });
    entries.push({ type: 'item', id: p.kind, label: p.label, icon: p.icon, hint: p.keys || undefined, onPick: () => onOpen(p.kind) });
  });
  return entries;
}

interface Props {
  state: SideState;
  onState(state: SideState): void;
  /** Open a pane from the list or the "+" (the side chat starts as it opens). */
  onOpen(kind: PaneKind): void;
  /** Whether the panel has the thread's width, the conversation set aside. */
  expanded: boolean;
  onExpand(expanded: boolean): void;
  /** Hide the panel (Cmd+.). */
  onHide(): void;
  /** Whether the panel is hidden: its panes are kept, only the minimized and popped-out ones in sight. */
  collapsed?: boolean;
  /** The thread's id and title, for a popped-out pane's window. */
  threadId?: string;
  title?: string;
  /** What a pane shows. */
  render(kind: PaneKind): ReactNode;
  /** Whether the thread has a plan and background work to show: their panes are offered only then. */
  shown?: Shown;
  /** The buttons the pane in front offers, at the right of the tabs. */
  actions?(kind: PaneKind): ReactNode;
}

/** What a dragged tab carries, so a drop from elsewhere (a thread, a file) is ignored. */
const TAB_DRAG = 'application/x-koda-pane';
/** The least the conversation keeps beside the panel, and the space around a minimized pane. */
const CONVERSATION_LEAST = 300;
const MARGIN = 12;

type Box = { left: number; top: number; width: number; height: number };

/** Where the conversation is on screen, kept current, for a minimized pane's corner. */
function useChatBox(panel: RefObject<HTMLElement | null>, on: boolean): Box | null {
  const [box, setBox] = useState<Box | null>(null);
  useLayoutEffect(() => {
    if (!on) return setBox(null);
    const chat = panel.current?.parentElement?.querySelector<HTMLElement>('.transcript-area');
    if (!chat) return;
    const measure = () => {
      const r = chat.getBoundingClientRect();
      // The conversation set aside (Expand): the minimized pane waits.
      if (r.width === 0 || r.height === 0) return setBox(null);
      setBox((was) =>
        was && was.left === r.left && was.top === r.top && was.width === r.width && was.height === r.height
          ? was
          : { left: r.left, top: r.top, width: r.width, height: r.height },
      );
    };
    const watch = new ResizeObserver(measure);
    watch.observe(chat);
    window.addEventListener('resize', measure);
    measure();
    return () => {
      watch.disconnect();
      window.removeEventListener('resize', measure);
    };
  }, [panel, on]);
  return box;
}

/** A minimized pane's place: its corner of the conversation, inside the margin. */
function placed(m: Minimized, box: Box) {
  const width = Math.max(MINIMIZED_LEAST.width, Math.min(m.width, box.width - 2 * MARGIN));
  const height = Math.max(MINIMIZED_LEAST.height, Math.min(m.height, box.height - 2 * MARGIN));
  const left = m.corner.endsWith('left') ? box.left + MARGIN : box.left + box.width - MARGIN - width;
  const top = m.corner.startsWith('top') ? box.top + MARGIN : box.top + box.height - MARGIN - height;
  return { left, top, width, height };
}

export function SidePanel({ state, onState, onOpen, expanded, onExpand, onHide, collapsed, threadId, title, render, actions, shown }: Props) {
  const panel = useRef<HTMLElement>(null);
  // A popped-out pane's window is the thread's, kept with its panel
  // (`sidePanels.ts`): the user closing it docks the pane back.
  const thread = threadId ?? 'thread';
  const popOut = (kind: PaneKind) => {
    const label = paneOf(kind).label;
    const opened = openPaneWindow(paneWindowName(thread, kind), title ? `${label} — ${title}` : label, () =>
      poppedWindowClosed(thread, kind),
    );
    if (!opened) return;
    keepPoppedWindow(thread, kind, opened);
    onState(poppedPane(state, kind));
  };
  const dock = (kind: PaneKind) => onState(dockedPane(state, kind));
  const [width, setWidth] = useState<number | null>(() => savedWidth(localStorage));
  const [dragging, setDragging] = useState<PaneKind | null>(null);
  const minimized = state.minimized ?? null;
  const box = useChatBox(panel, Boolean(minimized));
  // A minimized pane being moved: where its top left follows the pointer.
  const [moving, setMoving] = useState<{ left: number; top: number } | null>(null);
  const tabs = shownTabs(state);
  const active = state.active && tabs.includes(state.active) ? state.active : null;

  // Drag the panel's left edge to resize it, as Claude Code's pane edges.
  const resizeFrom = (e: PointerEvent<HTMLDivElement>) => {
    const el = panel.current;
    const room = el?.parentElement?.getBoundingClientRect().width;
    if (!el || !room) return;
    e.preventDefault();
    const startX = e.clientX;
    const start = el.getBoundingClientRect().width;
    const most = Math.max(SIDE_LEAST, room - CONVERSATION_LEAST);
    let now = start;
    const move = (m: globalThis.PointerEvent) => {
      now = Math.min(most, Math.max(SIDE_LEAST, start + startX - m.clientX));
      setWidth(now);
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      saveWidth(localStorage, now);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };
  const resizeBy = (step: number) => {
    const el = panel.current;
    const room = el?.parentElement?.getBoundingClientRect().width;
    if (!el || !room) return;
    const next = Math.min(Math.max(SIDE_LEAST, room - CONVERSATION_LEAST), Math.max(SIDE_LEAST, el.getBoundingClientRect().width + step));
    setWidth(next);
    saveWidth(localStorage, next);
  };

  // Drag a minimized pane by its header to another corner.
  const moveFrom = (e: PointerEvent<HTMLDivElement>) => {
    if (!minimized || !box || (e.target as HTMLElement).closest('button')) return;
    e.preventDefault();
    const at = placed(minimized, box);
    const dx = e.clientX - at.left;
    const dy = e.clientY - at.top;
    const move = (m: globalThis.PointerEvent) => setMoving({ left: m.clientX - dx, top: m.clientY - dy });
    const up = (m: globalThis.PointerEvent) => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      setMoving(null);
      onState({ ...state, minimized: { ...minimized, corner: nearestCorner(m.clientX, m.clientY, box) } });
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };
  // Resize it from the corner nearest the conversation's middle.
  const sizeFrom = (e: PointerEvent<HTMLDivElement>) => {
    if (!minimized || !box) return;
    e.preventDefault();
    e.stopPropagation();
    const start = placed(minimized, box);
    const x0 = e.clientX;
    const y0 = e.clientY;
    const right = minimized.corner.endsWith('right');
    const bottom = minimized.corner.startsWith('bottom');
    let size = { width: start.width, height: start.height };
    const move = (m: globalThis.PointerEvent) => {
      size = {
        width: Math.max(MINIMIZED_LEAST.width, start.width + (right ? x0 - m.clientX : m.clientX - x0)),
        height: Math.max(MINIMIZED_LEAST.height, start.height + (bottom ? y0 - m.clientY : m.clientY - y0)),
      };
      onState({ ...state, minimized: { ...minimized, ...size } });
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };

  const style = width !== null && !expanded ? { flex: `0 1 ${width}px` } : undefined;
  return (
    <aside
      className={collapsed ? 'side-panel collapsed' : 'side-panel'}
      data-testid="side-panel"
      aria-label="Side panel"
      ref={panel}
      style={style}
    >
      {!expanded && !collapsed && (
        <div
          className="side-resize"
          role="separator"
          aria-orientation="vertical"
          aria-label="Resize side panel"
          tabIndex={0}
          onPointerDown={resizeFrom}
          // Double-click gives the panel its first width back.
          onDoubleClick={() => {
            setWidth(null);
            saveWidth(localStorage, null);
          }}
          onKeyDown={(e) => {
            if (e.key === 'ArrowLeft') resizeBy(24);
            else if (e.key === 'ArrowRight') resizeBy(-24);
            else return;
            e.preventDefault();
          }}
        />
      )}
      <div className="side-tabs">
        <div className="side-tab-list" role="tablist">
          {tabs.map((kind) => {
            const pane = paneOf(kind);
            return (
              <span
                key={kind}
                className={['side-tab', kind === active && 'active', kind === dragging && 'dragging'].filter(Boolean).join(' ')}
                draggable
                data-pane={kind}
                onDragStart={(e) => {
                  e.dataTransfer.setData(TAB_DRAG, kind);
                  e.dataTransfer.effectAllowed = 'move';
                  setDragging(kind);
                }}
                onDragEnd={() => setDragging(null)}
                onDragOver={(e) => {
                  if (!e.dataTransfer.types.includes(TAB_DRAG)) return;
                  e.preventDefault();
                  e.dataTransfer.dropEffect = 'move';
                }}
                onDrop={(e) => {
                  const from = e.dataTransfer.getData(TAB_DRAG) as PaneKind;
                  if (!from) return;
                  e.preventDefault();
                  setDragging(null);
                  onState(movedPane(state, from, kind));
                }}
              >
                <button role="tab" aria-selected={kind === active} onClick={() => onState({ ...state, active: kind })}>
                  {pane.icon}
                  <span className="side-tab-label">{pane.label}</span>
                </button>
                <button className="tab-close" aria-label={`Close ${pane.label}`} onClick={() => onState(withoutPane(state, kind))}>
                  <CloseIcon />
                </button>
              </span>
            );
          })}
          <MenuButton label="Open a pane" entries={addEntries(onOpen, shown)} className="icon-button">
            <PlusIcon />
          </MenuButton>
        </div>
        <div className="side-actions">
          {active && actions?.(active)}
          {active && MINIMIZABLE.includes(active) && (
            <button
              className="icon-button"
              aria-label={`Minimize ${paneOf(active).label}`}
              title="Minimize"
              onClick={() => onState(minimizedPane(state, active))}
            >
              <MinimizeIcon />
            </button>
          )}
          {active && POPPABLE.includes(active) && (
            <button
              className="icon-button"
              aria-label={`Pop out ${paneOf(active).label}`}
              title="Pop out into its own window"
              onClick={() => popOut(active)}
            >
              <PopOutIcon />
            </button>
          )}
          {tabs.length > 0 && (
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
      {/* Every open pane stays drawn, the minimized one in its corner. A
          popped-out Terminal or Files is drawn by the app (`PoppedPanes`),
          so its window stays open while another thread is on screen. */}
      {state.tabs.map((kind) => {
        if (state.popped?.includes(kind)) {
          const popped = KEPT_POPPED.includes(kind) ? undefined : poppedWindow(thread, kind);
          return popped ? (
            <PoppedOut key={kind} kind={kind} window={popped} onDock={() => dock(kind)} actions={actions?.(kind)}>
              {render(kind)}
            </PoppedOut>
          ) : null;
        }
        if (kind === minimized?.kind) {
          const pane = paneOf(kind);
          const at = box ? placed(minimized, box) : null;
          const where = at && moving ? { ...at, left: moving.left, top: moving.top } : at;
          return (
            <div
              key={kind}
              className={`side-body minimized corner-${minimized.corner}`}
              data-testid="minimized-pane"
              role="region"
              aria-label={pane.label}
              hidden={!where}
              style={where ? { left: where.left, top: where.top, width: where.width, height: where.height } : undefined}
            >
              <div className="minimized-head" onPointerDown={moveFrom}>
                {pane.icon}
                <span>{pane.label}</span>
                <button
                  className="icon-button"
                  aria-label={`Expand ${pane.label}`}
                  title="Expand"
                  onClick={() => onState(withPane(state, kind))}
                >
                  <ExpandIcon />
                </button>
              </div>
              <div className="minimized-body">{render(kind)}</div>
              <div className={`minimized-grip ${minimized.corner}`} aria-hidden="true" onPointerDown={sizeFrom} />
            </div>
          );
        }
        return (
          <div key={kind} className="side-body" role="tabpanel" hidden={kind !== active}>
            {render(kind)}
          </div>
        );
      })}
      {!active && (
        // Nothing in front: what can be opened, as Claude Code lists its panes.
        <div className="side-empty">
          <div className="side-menu">
            {offeredPanes(shown).map((p) => (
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

/**
 * A pane in its own window: its header names it, with the pane's own
 * buttons and Dock, which puts it back in the side panel. The window closes
 * when its thread's panel no longer has the pane popped out
 * (`sidePanels.ts`).
 */
export function PoppedOut({
  kind,
  window: popped,
  onDock,
  actions,
  children,
}: {
  kind: PaneKind;
  window: PaneWindow;
  onDock(): void;
  actions?: ReactNode;
  children: ReactNode;
}) {
  const pane = paneOf(kind);
  useDictationEndsIn(popped.view);
  return createPortal(
    <div className="pane-window-pane" data-testid="popped-out-pane" data-pane={kind}>
      <div className="side-tabs pane-window-head">
        <span className="pane-window-title">
          {pane.icon}
          {pane.label}
        </span>
        <div className="side-actions">
          {actions}
          <button className="icon-button" aria-label={`Dock ${pane.label}`} title="Dock in the side panel" onClick={onDock}>
            <DockIcon />
          </button>
        </div>
      </div>
      <div className="side-body">{children}</div>
    </div>,
    popped.root,
  );
}
