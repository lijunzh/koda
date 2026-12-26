// What the user wrote, stored for the app's next start: a box's words and
// comments, a queued prompt back in the box, and nothing for an empty one.
import { afterEach, expect, it, vi } from 'vitest';

const held = new Map<string, string>();
vi.stubGlobal('localStorage', {
  getItem: (key: string) => held.get(key) ?? null,
  setItem: (key: string, value: string) => void held.set(key, value),
  removeItem: (key: string) => void held.delete(key),
});

/** The app's boxes as a start finds them. */
async function started() {
  vi.resetModules();
  return import('../src/renderer/drafts');
}

afterEach(() => vi.useRealTimers());

it('gives back what was typed and queued when the app starts again, without what was attached', async () => {
  vi.useFakeTimers();
  const { editDraft, queuedId } = await started();
  editDraft('a', (d) => ({
    ...d,
    text: 'half typed',
    attachments: [{ path: '/tmp/x.png', name: 'x.png', kind: 'image' }],
    queued: [{ id: queuedId(), text: 'then run the tests', input: [] }],
  }));
  editDraft('b', (d) => ({ ...d, text: 'sent' }));
  editDraft('b', (d) => ({ ...d, text: '' }));
  await vi.advanceTimersByTimeAsync(1_000);

  const { draftOf, EMPTY_DRAFT, dropDraft } = await started();
  expect(draftOf('a')).toEqual({ ...EMPTY_DRAFT, text: 'then run the tests\n\nhalf typed' });
  expect(draftOf('b')).toBe(EMPTY_DRAFT);
  // Its thread deleted: nothing is stored any more.
  dropDraft('a');
  await vi.advanceTimersByTimeAsync(1_000);
  expect(held.size).toBe(0);
});
