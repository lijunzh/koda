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

  const { draftOf, EMPTY_DRAFT, dropDraft, neverStore, editDraft: editDraft2 } = await started();
  expect(draftOf('a')).toEqual({ ...EMPTY_DRAFT, text: 'then run the tests\n\nhalf typed' });
  expect(draftOf('b')).toBe(EMPTY_DRAFT);
  // Its thread deleted: nothing is stored any more.
  dropDraft('a');
  // Nor is a side chat's box, which goes with the app.
  neverStore('fork');
  editDraft2('fork', (d) => ({ ...d, text: 'aside' }));
  await vi.advanceTimersByTimeAsync(1_000);
  expect(held.size).toBe(0);
});

it('gives back comments, on the lines they quote, and one written since beside them', async () => {
  vi.useFakeTimers();
  const on = { path: 'a.ts', before: 'one\ntwo\nthree\n', lines: [2, 2] as [number, number], now: [2, 2] as [number, number], quote: 'two' };
  const first = await started();
  const { startComment } = await import('../src/renderer/comments');
  first.editDraft('a', (d) => startComment(d, on));
  first.editDraft('a', (d) => ({ ...d, commenting: { ...d.commenting!, note: 'say deux' } }));
  await vi.advanceTimersByTimeAsync(1_000);
  // The file's text isn't stored with it.
  expect([...held.values()].join()).not.toContain('three');

  const { draftOf, editDraft } = await started();
  const comments = await import('../src/renderer/comments');
  editDraft('a', (d) => comments.startComment(d, { ...on, lines: [3, 3], quote: 'three' }));
  editDraft('a', (d) => comments.added({ ...d, commenting: { ...d.commenting!, note: 'say trois' } }));
  expect(draftOf('a').comments.map((c) => c.note)).toEqual(['say deux', 'say trois']);
  const [restored] = draftOf('a').comments;
  expect(comments.follow(restored, 'zero\none\ntwo\nthree\n')).toMatchObject({ now: [3, 3] });
  expect(comments.follow(restored, 'one\nthree\n')).toMatchObject({ now: null });
  // In two places now: better none than a wrong one.
  expect(comments.follow(restored, 'one\ntwo\ntwo\n')).toMatchObject({ now: null });
  // One that had moved is stored where it was by then, and a cut quote is found.
  const long = Array.from({ length: 70 }, (_, i) => `line ${i}`);
  const cut = comments.withoutFiles({ ...restored, lines: [1, 70], now: [3, 72], quote: [...long.slice(0, 60), '…'].join('\n') } as typeof restored);
  expect(comments.follow(cut, ['a', 'b', ...long].join('\n'))).toMatchObject({ lines: [3, 72], now: [3, 72] });
});

it('keeps what is typed on a New thread page while its pane shows one, and gives the first page what the last start left', async () => {
  held.clear();
  vi.resetModules();
  const first = await import('../src/renderer/newThreadText');
  expect(first.newThreadText(1)).toBe('');
  first.keepNewThreadText(1, 'a long prompt');
  // The server's page stood in its place, and the page is drawn again.
  expect(first.newThreadText(1)).toBe('a long prompt');
  first.newThreadText(2);
  first.keepNewThreadText(2, '');
  first.onlyNewThreads([1]);

  vi.resetModules();
  const next = await import('../src/renderer/newThreadText');
  expect(next.newThreadText(7)).toBe('a long prompt');
  expect(next.newThreadText(8)).toBe('');
  next.keepNewThreadText(7, 'a long prompt');
  // Its pane shows a thread now.
  next.onlyNewThreads([8]);
  expect(held.size).toBe(0);
});
