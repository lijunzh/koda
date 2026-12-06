// A file or link dropped where nothing takes it does nothing: Claude Code's
// desktop app takes dropped files in its prompt box, and Electron's
// security checklist has an app limit where its page can go. Chromium's
// default for a drop nobody handles is to load what was dropped; Electron
// turns that off (`navigateOnDragDrop`), and `will-navigate` in `main.ts`
// refuses any address but the app's, but a load the window refuses has
// still started, and the page shouldn't rest on both staying so. The places
// that take a drop (the prompt box's files, a session dragged to split the
// view, a side panel tab moved) say so first, with `preventDefault`, and
// are left to it; so is text dragged into a text field, which the field
// takes itself.

/** What the guard reads of a drag event. */
export interface DragLike {
  defaultPrevented: boolean;
  dataTransfer: { types: readonly string[]; dropEffect?: string } | null;
  target: unknown;
}

/** Whether `target` is in a text field, as a field of this page or a popped-out pane's window. */
function inTextField(target: unknown): boolean {
  const el = target as { closest?: (selector: string) => unknown } | null;
  return typeof el?.closest === 'function' && Boolean(el.closest('input, textarea, [contenteditable]:not([contenteditable="false"])'));
}

/** Whether nothing took this drag: a file anywhere, anything else outside a text field. */
export function unclaimed(e: DragLike): boolean {
  if (e.defaultPrevented) return false;
  const files = e.dataTransfer?.types.includes('Files') ?? false;
  return files || !inTextField(e.target);
}

/**
 * Refuse every drag over `view` and drop on it that nothing in its page
 * took. Listened for at the window, after the page's own handlers; returns
 * the way to stop.
 */
export function guardDrops(view: Pick<EventTarget, 'addEventListener' | 'removeEventListener'>): () => void {
  const refuse = (event: Event) => {
    const e = event as unknown as DragLike;
    if (!unclaimed(e)) return;
    event.preventDefault();
    // The pointer says nothing would happen here.
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'none';
  };
  view.addEventListener('dragover', refuse);
  view.addEventListener('drop', refuse);
  return () => {
    view.removeEventListener('dragover', refuse);
    view.removeEventListener('drop', refuse);
  };
}
