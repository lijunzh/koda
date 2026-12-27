// The app's own menus, in place of the browser's select: a button that opens
// a list of entries, some checked, some with a line of description or a
// number key, some opening a further list, as Claude Code's desktop app has
// for the model, the effort, the mode and a thread's actions.
import { type CSSProperties, type ReactNode, useEffect, useRef, useState } from 'react';
import { ChevronRightIcon } from './Icons';

export type Entry =
  | {
      type: 'item';
      id: string;
      label: string;
      /** A second, quieter part of the label. */
      detail?: string;
      /** A small tag after the label, such as "Recommended"; `warn` for one to be careful with. */
      tag?: { text: string; warn?: boolean };
      /** A line under the label. */
      description?: string;
      /** A key that picks it while the menu is open, shown at the right; a choice that is checked shows its check there instead. */
      hint?: string;
      checked?: boolean;
      /** A setting turned on or off (a checkbox), rather than one choice of several. */
      toggle?: boolean;
      /** A drawn icon ahead of the label, as Claude's side panel "+" has. */
      icon?: ReactNode;
      disabled?: boolean;
      danger?: boolean;
      onPick(): void;
    }
  | { type: 'submenu'; id: string; label: string; detail?: string; entries: Entry[] | (() => Promise<Entry[]>) }
  | { type: 'heading'; label: string }
  /** A line or two about the entries under it. */
  | { type: 'note'; text: string }
  | { type: 'separator' };

interface ListProps {
  entries: Entry[];
  label: string;
  className: string;
  /** Where a menu opened at the pointer goes. */
  style?: CSSProperties;
  close(): void;
}

/** A menu's entries; `MenuButton` opens one under a button, a context menu at the pointer. */
export function MenuList({ entries, label, className, style, close }: ListProps) {
  /** The open submenu, and its entries once they are there. */
  const [sub, setSub] = useState<{ id: string; entries: Entry[] | null } | null>(null);
  const openSub = (entry: Extract<Entry, { type: 'submenu' }>) => {
    if (sub?.id === entry.id) return;
    if (Array.isArray(entry.entries)) {
      setSub({ id: entry.id, entries: entry.entries });
      return;
    }
    setSub({ id: entry.id, entries: null });
    void entry.entries().then(
      (loaded) => setSub((now) => (now?.id === entry.id ? { id: entry.id, entries: loaded } : now)),
      () => setSub((now) => (now?.id === entry.id ? { id: entry.id, entries: [] } : now)),
    );
  };
  return (
    <div className={className} style={style} role="menu" aria-label={label}>
      {entries.map((entry, i) => {
        if (entry.type === 'separator') return <hr key={i} />;
        if (entry.type === 'heading') {
          return (
            <div key={i} className="menu-heading">
              {entry.label}
            </div>
          );
        }
        if (entry.type === 'note') {
          return (
            <div key={i} className="menu-note">
              {entry.text}
            </div>
          );
        }
        if (entry.type === 'submenu') {
          const open = sub?.id === entry.id;
          return (
            <div key={entry.id} className="menu-sub" onMouseEnter={() => openSub(entry)}>
              <button role="menuitem" aria-haspopup="menu" aria-expanded={open} onClick={() => openSub(entry)}>
                <span className="menu-label">{entry.label}</span>
                {entry.detail && <span className="meta">{entry.detail}</span>}
                <span className="meta submenu-chevron" aria-hidden>
                  <ChevronRightIcon size={14} />
                </span>
              </button>
              {open &&
                (sub.entries === null ? (
                  <div className="menu side">
                    <div className="menu-heading">Loading…</div>
                  </div>
                ) : sub.entries.length === 0 ? (
                  <div className="menu side">
                    <div className="menu-heading">Nothing here</div>
                  </div>
                ) : (
                  <MenuList entries={sub.entries} label={entry.label} className="menu side" close={close} />
                ))}
            </div>
          );
        }
        return (
          <button
            key={entry.id}
            role={entry.checked === undefined ? 'menuitem' : entry.toggle ? 'menuitemcheckbox' : 'menuitemradio'}
            aria-checked={entry.checked}
            disabled={entry.disabled}
            className={entry.danger ? 'danger' : undefined}
            onMouseEnter={() => setSub(null)}
            onClick={() => {
              close();
              entry.onPick();
            }}
          >
            {entry.icon && (
              <span className="menu-icon" aria-hidden>
                {entry.icon}
              </span>
            )}
            <span className="menu-label">
              {entry.label}
              {entry.detail && <span className="meta"> {entry.detail}</span>}
              {/* The space keeps the two apart for a screen reader. */}
              {entry.tag && <> <span className={entry.tag.warn ? 'menu-tag warn' : 'menu-tag'}>{entry.tag.text}</span></>}
              {entry.description && <span className="menu-description">{entry.description}</span>}
            </span>
            {entry.checked && (
              <span className="check" aria-hidden>
                ✓
              </span>
            )}
            {entry.hint && (entry.toggle || !entry.checked) && <span className="menu-hint">{entry.hint}</span>}
          </button>
        );
      })}
    </div>
  );
}

interface Props {
  /** What the control is, for assistive tech and tests. */
  label: string;
  /** What the button shows. */
  children: ReactNode;
  entries: Entry[];
  /** Open above the button, for a control at the bottom of the window. */
  up?: boolean;
  /** Line the menu up with the button's right edge. */
  right?: boolean;
  /** With Cmd+Shift, the letter that opens it (in the focused pane). */
  hotkey?: string;
  className?: string;
  /** Called as the menu opens. */
  onOpen?(): void;
}

export function MenuButton({ label, children, entries, up, right, hotkey, className, onOpen }: Props) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLSpanElement>(null);
  const opening = useRef(onOpen);
  opening.current = onOpen;
  useEffect(() => {
    if (open) opening.current?.();
  }, [open]);
  useEffect(() => {
    if (!hotkey) return;
    const onKey = (e: KeyboardEvent) => {
      if (!e.metaKey || !e.shiftKey || e.key.toLowerCase() !== hotkey) return;
      if (!anchor.current?.checkVisibility()) return;
      const pane = anchor.current.closest('.pane');
      if (pane && !pane.classList.contains('focused') && document.querySelectorAll('.pane').length > 1) return;
      e.preventDefault();
      setOpen((o) => !o);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [hotkey]);
  // The window the menu is in: a popped-out pane's has its own clicks and keys.
  const view = () => anchor.current?.ownerDocument.defaultView ?? window;
  useEffect(() => {
    if (!open) return;
    const outside = (e: MouseEvent) => {
      if (!anchor.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        // The menu's alone: with the cursor in the prompt box, it would stop the turn too.
        e.preventDefault();
        e.stopPropagation();
        setOpen(false);
        return;
      }
      // A number key picks the entry that shows it.
      const hinted = entries.find((entry) => entry.type === 'item' && entry.hint === e.key && !entry.disabled);
      if (hinted?.type === 'item' && !e.metaKey && !e.ctrlKey && !e.altKey) {
        e.preventDefault();
        setOpen(false);
        hinted.onPick();
      }
    };
    const away = () => setOpen(false);
    const there = view();
    there.addEventListener('mousedown', outside);
    there.addEventListener('keydown', onKey, true);
    there.addEventListener('blur', away);
    return () => {
      there.removeEventListener('mousedown', outside);
      there.removeEventListener('keydown', onKey, true);
      there.removeEventListener('blur', away);
    };
  }, [open, entries]);
  return (
    <span className="menu-anchor" ref={anchor}>
      <button
        className={className ?? 'menu-button'}
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        title={label}
        onClick={() => setOpen((o) => !o)}
      >
        {children}
      </button>
      {open && (
        <MenuList
          entries={entries}
          label={label}
          className={['menu anchored', up && 'up', right && 'right'].filter(Boolean).join(' ')}
          close={() => setOpen(false)}
        />
      )}
    </span>
  );
}
