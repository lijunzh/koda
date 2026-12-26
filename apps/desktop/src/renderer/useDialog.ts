import { type RefObject, useEffect, useRef } from 'react';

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
      if (!document.activeElement || document.activeElement === document.body) before?.focus();
    };
  }, []);
  return dialog;
}
