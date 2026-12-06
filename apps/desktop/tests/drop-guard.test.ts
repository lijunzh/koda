// A drop where nothing in the page takes it does nothing: a file anywhere,
// a link or text outside a text field. What a place took (the prompt box's
// files, a session dragged to split the view) and text dropped in a text
// field are left to it.
import { describe, expect, it } from 'vitest';
import { type DragLike, guardDrops, unclaimed } from '../src/renderer/dropGuard';

/** An element as far as the guard reads it: whether it is in a text field. */
const element = (inField: boolean) => ({ closest: (selector: string) => (inField && selector.includes('textarea') ? {} : null) });

/** A drag event of `types` at `target`, dispatched on `view`; what the page could see of it after. */
function drag(view: EventTarget, type: 'dragover' | 'drop', types: string[], target: unknown, takenFirst = false) {
  const event = new Event(type, { cancelable: true });
  const dataTransfer = { types, dropEffect: 'copy' };
  Object.defineProperty(event, 'dataTransfer', { value: dataTransfer });
  // The page's own handlers run before the window hears it.
  if (takenFirst) event.preventDefault();
  Object.defineProperty(event, 'target', { value: target });
  view.dispatchEvent(event);
  return { refused: event.defaultPrevented && !takenFirst, dropEffect: dataTransfer.dropEffect };
}

describe('the drop guard', () => {
  it('refuses a file anywhere nothing took it, and anything else outside a text field', () => {
    const cases: Array<[string, DragLike, boolean]> = [
      ['a file on the conversation', { defaultPrevented: false, dataTransfer: { types: ['Files'] }, target: element(false) }, true],
      ['a file on a text field', { defaultPrevented: false, dataTransfer: { types: ['Files'] }, target: element(true) }, true],
      ['a file the prompt box took', { defaultPrevented: true, dataTransfer: { types: ['Files'] }, target: element(true) }, false],
      ['a link on the terminal pane', { defaultPrevented: false, dataTransfer: { types: ['text/uri-list'] }, target: element(false) }, true],
      ['a link on a text field', { defaultPrevented: false, dataTransfer: { types: ['text/uri-list', 'text/plain'] }, target: element(true) }, false],
      ['a session dropped to split', { defaultPrevented: true, dataTransfer: { types: ['application/x-koda-session'] }, target: element(false) }, false],
      ['something with no element', { defaultPrevented: false, dataTransfer: null, target: null }, true],
    ];
    for (const [what, event, expected] of cases) expect(unclaimed(event), what).toBe(expected);
  });

  it('listens on the window for drags and drops, until stopped', () => {
    const view = new EventTarget();
    const stop = guardDrops(view);
    expect(drag(view, 'dragover', ['Files'], element(false))).toEqual({ refused: true, dropEffect: 'none' });
    expect(drag(view, 'drop', ['Files'], element(false))).toEqual({ refused: true, dropEffect: 'none' });
    expect(drag(view, 'drop', ['text/uri-list'], element(false)).refused).toBe(true);
    // Taken by the prompt box: its drop effect stays.
    expect(drag(view, 'dragover', ['Files'], element(true), true)).toEqual({ refused: false, dropEffect: 'copy' });
    // Text into a text field: the field's.
    expect(drag(view, 'drop', ['text/plain'], element(true))).toEqual({ refused: false, dropEffect: 'copy' });
    stop();
    expect(drag(view, 'drop', ['Files'], element(false)).refused).toBe(false);
  });
});
