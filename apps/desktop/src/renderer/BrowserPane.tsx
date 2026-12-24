// The Browser pane, as Claude Code's desktop app has one (as of
// 2026-11-29): Back, Forward, Reload and "Type a URL" over
// the page, and a "⋯" of Open in your browser, Copy link, Save screenshot,
// Open HTML file, Viewport, Keep cookies, Import cookies…, Manage imported
// cookies and Clear browsing data; empty, it
// offers to find a dev server to preview. Keep cookies is Claude's: Until
// quit, Shared (every session in the project) or Per session
// (`main/browser-storage.ts`). The page is the main process's
// (`browser-views.ts`), laid over this pane's place; it steps aside while
// a menu or a dialog of the app's is open, since it is drawn above them.
// It is the session's, as Claude Code's Browser is: kept, hidden, while
// another session is on screen, and shown again with its pane; it closes
// with its tab or its session (`sidePanels.ts`).
import { useEffect, useRef, useState } from 'react';
import type { BrowserState } from '../main/browser';
import type { KeepCookies } from '../main/browser-storage';
import { ArrowLeftIcon, ArrowRightIcon, CloseIcon, GlobeIcon, MoreIcon, ReloadIcon } from './Icons';
import { ImportCookies, ManageImported } from './ImportCookies';
import { type Entry, MenuButton } from './Menu';
import { browserIdOf, dropBrowserId, onPaneEnd } from './sidePanels';

onPaneEnd('browser', {
  // The Browser's tab closed: its page does.
  closed: (sessionId) => {
    const id = dropBrowserId(sessionId);
    if (id) void window.koda.browserClose(id).catch(() => {});
  },
  // The session went: the main process closes its page as it hears so.
  forgotten: (sessionId) => void dropBrowserId(sessionId),
});

/** Whether something of the app's is open over the panes: a menu, a dialog. */
function covered(): boolean {
  return Boolean(document.querySelector('[role="menu"], [role="dialog"], .overlay'));
}

/** Claude's labels and hints for Keep cookies, in its order. */
export const KEEP_COOKIES: ReadonlyArray<{ value: KeepCookies; label: string; hint: string }> = [
  { value: 'none', label: 'Until quit', hint: 'Cookies are cleared when the app quits' },
  { value: 'shared', label: 'Shared', hint: 'Every session in a project shares cookies' },
  { value: 'session', label: 'Per session', hint: 'Each session keeps its own cookies' },
];

/** Where the Browser keeps cookies, kept current. */
export function useKeepCookies(): [KeepCookies | null, (keep: KeepCookies) => void] {
  const [keep, setKeep] = useState<KeepCookies | null>(null);
  useEffect(() => {
    let live = true;
    void window.koda.browserKeepCookies().then((k) => live && setKeep(k), () => {});
    const stop = window.koda.onBrowserKeepCookies((k) => setKeep(k));
    return () => {
      live = false;
      stop();
    };
  }, []);
  const set = (k: KeepCookies) => {
    setKeep(k);
    void window.koda.setBrowserKeepCookies(k).catch(() => void window.koda.browserKeepCookies().then(setKeep, () => {}));
  };
  return [keep, set];
}

interface Props {
  /** The session the page belongs to, and its project folder. */
  sessionId: string;
  folder: string | null;
}

export function BrowserPane({ sessionId, folder }: Props) {
  // The session's page, the same one each time the pane is drawn.
  const [id] = useState(() => browserIdOf(sessionId));
  const [ready, setReady] = useState(false);
  const [keep, setKeep] = useKeepCookies();
  const [state, setState] = useState<BrowserState | null>(null);
  const [typed, setTyped] = useState('');
  const [viewport, setViewport] = useState<'responsive' | 'mobile' | 'tablet'>('responsive');
  const [servers, setServers] = useState<string[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [dialog, setDialog] = useState<'import' | 'manage' | null>(null);
  const place = useRef<HTMLDivElement>(null);
  // Whether an address is being typed: a page that finishes loading, or
  // changes its title, doesn't write its own over it.
  const typing = useRef(false);
  const shown = Boolean(state?.url);

  useEffect(() => {
    let live = true;
    const show = (s: BrowserState) => {
      setState(s);
      if (!typing.current) setTyped(s.url);
    };
    // A page the session had already comes back as it was left.
    void window.koda.browserOpen(id, { sessionId, folder }).then((was) => {
      if (!live) return;
      if (was) {
        show(was);
        setViewport(was.viewport);
      }
      setReady(true);
    }, () => {});
    const stop = window.koda.onBrowserState((s) => {
      if (s.id === id) show(s);
    });
    // Drawn no more (its session left, the panel's view made again), the
    // page stays, hidden by the placement below; its tab's close closes it.
    return () => {
      live = false;
      stop();
    };
    // A pane belongs to one session: the side panel keys it by session.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id]);

  // The page goes where the pane is, and nowhere while it is hidden or covered.
  useEffect(() => {
    const el = place.current;
    if (!el || !ready) return;
    let last = '';
    const report = () => {
      const r = el.getBoundingClientRect();
      const visible = shown && r.width > 0 && r.height > 0 && el.offsetParent !== null && !covered();
      const rect = visible ? { x: r.x, y: r.y, width: r.width, height: r.height } : null;
      const key = JSON.stringify(rect);
      if (key === last) return;
      last = key;
      void window.koda.browserPlace(id, rect).catch(() => {});
    };
    const resize = new ResizeObserver(report);
    resize.observe(el);
    const dom = new MutationObserver(report);
    dom.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['hidden', 'class', 'style'] });
    window.addEventListener('resize', report);
    report();
    return () => {
      resize.disconnect();
      dom.disconnect();
      window.removeEventListener('resize', report);
      void window.koda.browserPlace(id, null).catch(() => {});
    };
  }, [id, shown, ready]);

  const go = (text: string) => {
    typing.current = false;
    setError(null);
    void window.koda.browserGo(id, text).catch((e: Error) => setError(e.message.replace(/^(Error invoking remote method '[^']+': )?(Error: )?/, '')));
  };
  const menuAct = (action: string, value?: string) => void window.koda.browserMenu(id, action, value).catch(() => {});

  const menu: Entry[] = [
    { type: 'item', id: 'external', label: 'Open in your browser', disabled: !shown, onPick: () => menuAct('openExternal') },
    { type: 'item', id: 'copy', label: 'Copy link', disabled: !shown, onPick: () => menuAct('copyLink') },
    { type: 'item', id: 'shot', label: 'Save screenshot', disabled: !shown, onPick: () => menuAct('screenshot') },
    { type: 'item', id: 'file', label: 'Open HTML file…', onPick: () => menuAct('openFile') },
    { type: 'separator' },
    {
      type: 'submenu',
      id: 'viewport',
      label: 'Viewport',
      detail: viewport[0].toUpperCase() + viewport.slice(1),
      entries: (['responsive', 'mobile', 'tablet'] as const).map(
        (v): Entry => ({
          type: 'item',
          id: v,
          label: v[0].toUpperCase() + v.slice(1),
          checked: viewport === v,
          onPick: () => {
            setViewport(v);
            menuAct('viewport', v);
          },
        }),
      ),
    },
    {
      type: 'submenu',
      id: 'cookies',
      label: 'Keep cookies',
      detail: KEEP_COOKIES.find((k) => k.value === keep)?.label,
      entries: KEEP_COOKIES.map(
        (k): Entry => ({
          type: 'item',
          id: k.value,
          label: k.label,
          description: k.hint,
          checked: keep === k.value,
          onPick: () => setKeep(k.value),
        }),
      ),
    },
    { type: 'item', id: 'import', label: 'Import cookies…', onPick: () => setDialog('import') },
    { type: 'item', id: 'manage', label: 'Manage imported cookies', onPick: () => setDialog('manage') },
    { type: 'item', id: 'clear', label: 'Clear browsing data', danger: true, onPick: () => menuAct('clear') },
  ];


  return (
    <div className="browser-pane" data-testid="browser-pane">
      <div className="browser-bar">
        <button className="icon-button" aria-label="Back" disabled={!state?.canGoBack} onClick={() => void window.koda.browserAct(id, 'back')}>
          <ArrowLeftIcon />
        </button>
        <button
          className="icon-button"
          aria-label="Forward"
          disabled={!state?.canGoForward}
          onClick={() => void window.koda.browserAct(id, 'forward')}
        >
          <ArrowRightIcon />
        </button>
        <button
          className="icon-button"
          aria-label={state?.loading ? 'Stop' : 'Reload'}
          disabled={!shown}
          onClick={() => void window.koda.browserAct(id, state?.loading ? 'stop' : 'reload')}
        >
          {state?.loading ? <CloseIcon /> : <ReloadIcon />}
        </button>
        <input
          className="browser-url"
          aria-label="Address"
          placeholder="Type a URL"
          value={typed}
          spellCheck={false}
          onChange={(e) => {
            typing.current = true;
            setTyped(e.target.value);
          }}
          onBlur={() => {
            // Left without Enter: the page's address, as it is by now. Not
            // when the user goes to another app.
            typing.current = false;
            if (document.hasFocus() && state?.url) setTyped(state.url);
          }}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && !e.nativeEvent.isComposing) go(typed);
          }}
        />
        {/* Claude's Browser keeps its "⋯" at the end of the address row. */}
        <MenuButton label="Browser settings" entries={menu} right className="icon-button">
          <MoreIcon />
        </MenuButton>
      </div>
      {error && <p className="problem browser-error">{error}</p>}
      <div className="browser-page" ref={place} data-testid="browser-page">
        {!shown && (
          <div className="files-empty">
            <span className="empty-icon">
              <GlobeIcon size={31} />
            </span>
            <p>Browse</p>
            <p className="meta">Type a URL to open a site. Koda's model doesn't use this page; it's yours.</p>
            <p className="meta">
              Preview your app instead?{' '}
              <button className="link" onClick={() => void window.koda.browserDetect().then(setServers)}>
                Detect dev server
              </button>
            </p>
            {servers && servers.length === 0 && <p className="meta">No dev server answers on the usual ports.</p>}
            {servers?.map((url) => (
              <button key={url} className="link" onClick={() => go(url)}>
                {url}
              </button>
            ))}
          </div>
        )}
      </div>
      {dialog === 'import' && <ImportCookies browser={id} keep={keep} onClose={() => setDialog(null)} />}
      {dialog === 'manage' && <ManageImported browser={id} onImport={() => setDialog('import')} onClose={() => setDialog(null)} />}
    </div>
  );
}
