// The side panel's panes: opened once, and the tab before takes a closed one's place.
import { describe, expect, it } from 'vitest';
import {
  dockedPane,
  MINIMIZED_SIZE,
  minimizedPane,
  movedPane,
  nearestCorner,
  poppedPane,
  savedWidth,
  saveWidth,
  type SideState,
  shownTabs,
  withoutPane,
  withPane,
} from '../src/renderer/SidePanel';

describe('side panel', () => {
  const empty: SideState = { tabs: [], active: null };

  it('opens a pane once, and goes to it when it is open', () => {
    const one = withPane(empty, 'changes');
    expect(one).toEqual({ tabs: ['changes'], active: 'changes' });
    const two = withPane(one, 'background');
    expect(withPane(two, 'changes')).toEqual({ tabs: ['changes', 'background'], active: 'changes' });
  });

  it('closes a pane, leaving the one before it in front, or the list of panes', () => {
    const two = withPane(withPane(empty, 'changes'), 'background');
    expect(withoutPane(two, 'background')).toEqual({ tabs: ['changes'], active: 'changes' });
    expect(withoutPane(withoutPane(two, 'background'), 'changes')).toEqual(empty);
    // Closing a tab that isn't in front leaves the front one.
    expect(withoutPane(two, 'changes')).toEqual({ tabs: ['background'], active: 'background' });
  });

  it('moves a dragged tab to where it was dropped', () => {
    const three: SideState = { tabs: ['changes', 'terminal', 'browser'], active: 'terminal' };
    expect(movedPane(three, 'browser', 'changes').tabs).toEqual(['browser', 'changes', 'terminal']);
    expect(movedPane(three, 'changes', 'browser').tabs).toEqual(['terminal', 'browser', 'changes']);
    expect(movedPane(three, 'terminal', 'terminal')).toBe(three);
    expect(movedPane(three, 'files', 'changes')).toBe(three);
    // The tab in front stays in front.
    expect(movedPane(three, 'browser', 'changes').active).toBe('terminal');
  });

  it('minimizes the Terminal, Browser or side chat to a corner, and brings it back', () => {
    const open: SideState = { tabs: ['changes', 'terminal'], active: 'terminal' };
    const small = minimizedPane(open, 'terminal');
    expect(small).toEqual({ tabs: ['changes', 'terminal'], active: 'changes', minimized: { kind: 'terminal', corner: 'bottom-right', ...MINIMIZED_SIZE } });
    expect(shownTabs(small)).toEqual(['changes']);
    // Only those three.
    expect(minimizedPane(open, 'changes')).toBe(open);
    // Opening it again (its shortcut, the "+") brings it back to the panel.
    expect(withPane(small, 'terminal')).toEqual({ tabs: ['changes', 'terminal'], active: 'terminal', minimized: null });
    // Minimizing another sends the first back to the tab row, in the same corner.
    const moved = { ...small, minimized: { ...small.minimized!, corner: 'top-left' as const } };
    const browser = minimizedPane(withPane(moved, 'browser'), 'browser');
    expect(browser.minimized).toEqual({ kind: 'browser', corner: 'top-left', ...MINIMIZED_SIZE });
    expect(shownTabs(browser)).toEqual(['changes', 'terminal']);
    // Closing it ends it.
    expect(withoutPane(small, 'terminal')).toEqual({ tabs: ['changes'], active: 'changes', minimized: null });
    // The only pane minimized: nothing in front.
    expect(minimizedPane({ tabs: ['side'], active: 'side' }, 'side').active).toBeNull();
  });

  it('puts a dropped pane in the nearest corner', () => {
    const box = { left: 100, top: 50, width: 400, height: 300 };
    expect(nearestCorner(120, 60, box)).toBe('top-left');
    expect(nearestCorner(480, 60, box)).toBe('top-right');
    expect(nearestCorner(120, 340, box)).toBe('bottom-left');
    expect(nearestCorner(480, 340, box)).toBe('bottom-right');
  });

  it("keeps the panel's width from one run to the next", () => {
    const kept = new Map<string, string>();
    const storage = {
      getItem: (k: string) => kept.get(k) ?? null,
      setItem: (k: string, v: string) => void kept.set(k, v),
      removeItem: (k: string) => void kept.delete(k),
    };
    expect(savedWidth(storage)).toBeNull();
    saveWidth(storage, 512.4);
    expect(savedWidth(storage)).toBe(512);
    saveWidth(storage, null);
    expect(savedWidth(storage)).toBeNull();
    kept.set('koda.sidePanelWidth', '12');
    expect(savedWidth(storage)).toBeNull();
    kept.set('koda.sidePanelWidth', 'wide');
    expect(savedWidth(storage)).toBeNull();
  });

  it('pops Changes, Files or the Terminal out of the tab row, and docks them back in front', () => {
    const open: SideState = { tabs: ['changes', 'terminal', 'side'], active: 'terminal' };
    const out = poppedPane(open, 'terminal');
    expect(out.popped).toEqual(['terminal']);
    expect(out.active).toBe('side');
    expect(shownTabs(out)).toEqual(['changes', 'side']);
    // Only those three; one popped out already stays as it is.
    expect(poppedPane(open, 'side')).toBe(open);
    expect(poppedPane(out, 'terminal')).toBe(out);
    // Two at once.
    const both = poppedPane(out, 'changes');
    expect(both.popped).toEqual(['terminal', 'changes']);
    expect(shownTabs(both)).toEqual(['side']);
    // Dock: back in the row, in front.
    expect(dockedPane(both, 'terminal')).toMatchObject({ popped: ['changes'], active: 'terminal' });
    expect(dockedPane(open, 'terminal')).toBe(open);
    // Its shortcut (or the "+") docks it too; closing it ends it.
    expect(withPane(both, 'changes')).toMatchObject({ popped: ['terminal'], active: 'changes' });
    expect(withoutPane(both, 'changes')).toMatchObject({ tabs: ['terminal', 'side'], popped: ['terminal'], active: 'side' });
  });
});
