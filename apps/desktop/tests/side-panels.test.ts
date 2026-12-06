// Sessions' side panels, kept while they're off screen: each session's tabs
// are its own, closing a tab ends what its pane runs (hiding, minimizing or
// leaving the session doesn't), a session left keeps its shell's and
// Terminal's window and its side chat's tab but docks Changes, and an
// archived or deleted session's panel, windows, panes and kept values go.
import { describe, expect, it, vi } from 'vitest';
import type { RpcMessage } from '../src/renderer/bridge';
import type { PaneWindow } from '../src/renderer/paneWindow';
import { keptBySession } from '../src/renderer/kept';
import { minimizedPane, poppedPane, withoutPane, withPane } from '../src/renderer/SidePanel';
import {
  browserIdOf,
  dropBrowserId,
  hearForPanels,
  keepPoppedWindow,
  leavePanel,
  NO_PANEL,
  onPaneEnd,
  panelOf,
  poppedWindow,
  poppedWindowClosed,
  updatePanel,
} from '../src/renderer/sidePanels';

const ended: string[] = [];
onPaneEnd('terminal', { closed: (id) => ended.push(`closed ${id}`), forgotten: (id) => ended.push(`forgotten ${id}`) });

const fakeWindow = (): PaneWindow => ({ view: {} as Window, root: {} as HTMLElement, close: vi.fn() });
const open = (id: string, ...kinds: Parameters<typeof withPane>[1][]) =>
  updatePanel(id, (p) => ({ ...p, shown: true, side: kinds.reduce(withPane, p.side) }));
const archived = (sessionId: string): RpcMessage => ({ jsonrpc: '2.0', method: 'session/archived', params: { sessionId } });

describe('kept side panels', () => {
  it('keeps each session’s panel apart, the same object until it changes', () => {
    open('a', 'terminal', 'browser');
    open('b', 'changes');
    updatePanel('a', (p) => ({ ...p, expanded: true }));
    const a = panelOf('a');
    expect(a.side).toEqual({ tabs: ['terminal', 'browser'], active: 'browser', minimized: undefined, popped: undefined });
    expect(a).toMatchObject({ shown: true, expanded: true });
    expect(panelOf('b').side.tabs).toEqual(['changes']);
    expect(panelOf('c')).toBe(NO_PANEL);
    updatePanel('a', (p) => p);
    expect(panelOf('a')).toBe(a);
  });

  it('ends a pane’s shell only when its tab closes, not when hidden or minimized', () => {
    ended.length = 0;
    open('t', 'terminal', 'changes');
    updatePanel('t', (p) => ({ ...p, shown: false }));
    updatePanel('t', (p) => ({ ...p, side: minimizedPane(p.side, 'terminal') }));
    leavePanel('t');
    expect(ended).toEqual([]);
    updatePanel('t', (p) => ({ ...p, side: withoutPane(p.side, 'terminal') }));
    expect(ended).toEqual(['closed t']);
  });

  it('shows the hidden panel with a minimized pane brought back or a popped-out one docked', () => {
    open('m', 'terminal', 'files');
    updatePanel('m', (p) => ({ ...p, side: minimizedPane(p.side, 'terminal'), shown: false }));
    updatePanel('m', (p) => ({ ...p, side: withPane(p.side, 'terminal') }));
    expect(panelOf('m').shown).toBe(true);
    const window = fakeWindow();
    keepPoppedWindow('m', 'files', window);
    updatePanel('m', (p) => ({ ...p, side: poppedPane(p.side, 'files'), shown: false }));
    // The user closes the window: the pane docks back, the panel shows, and
    // the window isn't closed again.
    poppedWindowClosed('m', 'files');
    expect(panelOf('m').side.popped).toEqual([]);
    expect(panelOf('m').shown).toBe(true);
    expect(poppedWindow('m', 'files')).toBeUndefined();
    expect(window.close).not.toHaveBeenCalled();
  });

  it('keeps a popped-out Terminal’s window and the side chat’s tab when its session is left, and docks Changes', () => {
    open('p', 'terminal', 'changes', 'side');
    const terminal = fakeWindow();
    const changes = fakeWindow();
    keepPoppedWindow('p', 'terminal', terminal);
    keepPoppedWindow('p', 'changes', changes);
    updatePanel('p', (p) => ({ ...p, side: poppedPane(poppedPane(p.side, 'terminal'), 'changes') }));
    leavePanel('p');
    expect(panelOf('p').side.tabs).toEqual(['terminal', 'changes', 'side']);
    expect(panelOf('p').side.popped).toEqual(['terminal']);
    expect(poppedWindow('p', 'terminal')).toBe(terminal);
    expect(terminal.close).not.toHaveBeenCalled();
    expect(changes.close).toHaveBeenCalled();
    expect(poppedWindow('p', 'changes')).toBeUndefined();
    // Docked from its window's header: the window closes.
    updatePanel('p', (p) => ({ ...p, side: withPane(p.side, 'terminal') }));
    expect(terminal.close).toHaveBeenCalled();
  });

  it('lets an archived or deleted session’s panel, windows and panes go, and leaving it then keeps nothing', () => {
    ended.length = 0;
    open('gone', 'terminal');
    const window = fakeWindow();
    keepPoppedWindow('gone', 'terminal', window);
    updatePanel('gone', (p) => ({ ...p, side: poppedPane(p.side, 'terminal') }));
    const comments = keptBySession<string[]>([]);
    comments.set('gone', ['line 3: why?']);
    comments.set('stays', ['kept']);
    hearForPanels([archived('gone')]);
    expect(panelOf('gone')).toBe(NO_PANEL);
    expect(comments.get('gone')).toEqual([]);
    expect(comments.get('stays')).toEqual(['kept']);
    expect(window.close).toHaveBeenCalled();
    expect(ended).toEqual(['forgotten gone']);
    leavePanel('gone');
    expect(panelOf('gone')).toBe(NO_PANEL);
  });

  it('gives a session’s Browser the same page id until its page goes', () => {
    const first = browserIdOf('web');
    expect(browserIdOf('web')).toBe(first);
    expect(browserIdOf('other')).not.toBe(first);
    expect(dropBrowserId('web')).toBe(first);
    expect(browserIdOf('web')).not.toBe(first);
  });
});
