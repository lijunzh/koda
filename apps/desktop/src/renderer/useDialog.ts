import { type RefObject, useEffect, useRef } from 'react';

/** Whether a window of the app's is open over everything: the keys are its own. */
export function windowOpen(): boolean {
  return document.querySelector('.overlay') !== null;
}

/**
 * A dialog's keys: opened, it takes them from the prompt box, where Esc would
 * stop a running turn and Enter send what is typed; Esc closes it, and closed
 * it gives them back. Put the ref on the dialog, with `tabIndex={-1}`.
 */
export function useDialog(onClose: () => void): RefObject<HTMLDivElement | null> {
  const dialog = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    const before = document.activeElement as HTMLElement | null;
    if (!dialog.current?.contains(before)) dialog.current?.focus();
    // On the window: a button that goes once pressed leaves the focus on
    // nothing. An open menu takes the first Esc itself (`Menu.tsx`).
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      e.preventDefault();
      close.current();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      // After the click that closed it, if one did, which takes the focus off
      // everything. The box that had it may have gone meanwhile.
      setTimeout(() => {
        if (windowOpen() || (document.activeElement && document.activeElement !== document.body)) return;
        const pane = document.querySelector('.pane.focused') ?? document.querySelector('.pane');
        const prompt = pane?.querySelector<HTMLElement>('[data-prompt-box]');
        (before?.isConnected && before !== document.body ? before : prompt)?.focus();
      });
    };
  }, []);
  return dialog;
}
