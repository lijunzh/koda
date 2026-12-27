// What a thread's side panes keep while the thread isn't on screen: its
// side chat (the fork, its transcript as events come, what its box holds),
// gone with its thread; and the Files pane's open file, whose auto save
// marks it saved only if it still shows what was written.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { RpcMessage } from '../src/renderer/bridge';
import { draftOf, editDraft } from '../src/renderer/drafts';

const koda = {
  startSideChat: vi.fn(async ({ threadId }: { threadId: string }) => ({
    thread: { id: `fork-of-${threadId}`, turns: [{ id: 'inherited', status: 'completed', items: [] }] },
  })),
  closeSideChat: vi.fn(async () => {}),
  request: vi.fn(async () => ({})),
  fileWrite: vi.fn(async (_target: unknown) => true),
  fileRead: vi.fn(async (_target: unknown) => ({ path: 'a.txt', text: 'on\r\ndisk\r\n', readOnly: null })),
};
(globalThis as unknown as { window: unknown }).window = { koda };
let autoSave = true;
vi.stubGlobal('localStorage', { getItem: () => JSON.stringify({ autoSave }), setItem: () => {}, removeItem: () => {} });

const { closeSideChat, hearForSideChats, openingDraftKey, sideChatOf, startSideChat } = await import('../src/renderer/sideChat');
const { fileText, flushSave, keptFiles, openFile, saveFile, saveLater, stepTo, withLineEnds } = await import('../src/renderer/FilesPane');
const { forgetPanel, updatePanel } = await import('../src/renderer/sidePanels');

const settled = () => new Promise((resolve) => setTimeout(resolve, 0));
const event = (method: string, params: Record<string, unknown>): RpcMessage => ({ jsonrpc: '2.0', method, params });

beforeEach(() => vi.clearAllMocks());

describe('a kept side chat', () => {
  it('keeps its fork and transcript with no pane drawn, and moves what was typed while it opened to the fork', async () => {
    editDraft(openingDraftKey('parent'), (d) => ({ ...d, text: 'typed while it opened' }));
    startSideChat('parent');
    expect(sideChatOf('parent').opening).toBe(true);
    await settled();
    const chat = sideChatOf('parent');
    expect(chat).toMatchObject({ id: 'fork-of-parent', inherited: 1, opening: false });
    expect(draftOf('fork-of-parent').text).toBe('typed while it opened');
    expect(draftOf(openingDraftKey('parent')).text).toBe('');
    // A turn in the fork, with no pane showing it.
    hearForSideChats([event('turn/started', { threadId: 'fork-of-parent', turn: { id: 't2', status: 'inProgress', items: [] } })]);
    expect(sideChatOf('parent').transcript!.turns.map((t) => t.id)).toEqual(['inherited', 't2']);
    // Another thread's events leave it as it was.
    const before = sideChatOf('parent');
    hearForSideChats([event('turn/started', { threadId: 'elsewhere', turn: { id: 'x', status: 'inProgress', items: [] } })]);
    expect(sideChatOf('parent')).toBe(before);
  });

  it('goes with its thread, leaving the deleting to the main process, and is deleted when closed', async () => {
    startSideChat('archived');
    startSideChat('closed');
    await settled();
    editDraft('fork-of-archived', (d) => ({ ...d, text: 'half a question' }));
    hearForSideChats([event('thread/archived', { threadId: 'archived' })]);
    expect(sideChatOf('archived').id).toBeNull();
    expect(draftOf('fork-of-archived').text).toBe('');
    expect(koda.closeSideChat).not.toHaveBeenCalled();
    closeSideChat('closed');
    expect(koda.closeSideChat).toHaveBeenCalledWith({ threadId: 'fork-of-closed' });
    expect(sideChatOf('closed').id).toBeNull();
  });

  it('deletes a fork that comes after its side chat was closed', async () => {
    startSideChat('quick');
    closeSideChat('quick');
    await settled();
    expect(koda.closeSideChat).toHaveBeenCalledWith({ threadId: 'fork-of-quick' });
    expect(sideChatOf('quick').id).toBeNull();
  });
});

describe('a kept Files pane', () => {
  const open = (text: string) =>
    keptFiles.set('s', (v) => ({ ...v, file: { path: 'a.txt', text, readOnly: null }, base: 'on disk', saved: 'unsaved' }));

  it('is read for a comment as it is on disk, once what auto save holds is written', async () => {
    open('edited');
    expect(await fileText('s', 'a.txt')).toBe('on\ndisk\n');
    expect(koda.fileWrite).toHaveBeenCalledWith(expect.objectContaining({ path: 'a.txt', text: 'edited' }));
    // Edits the user saves by hand aren't on disk for Koda to read.
    koda.fileWrite.mockClear();
    autoSave = false;
    open('edited again');
    expect(await fileText('s', 'a.txt')).toBe('on\ndisk\n');
    expect(koda.fileWrite).not.toHaveBeenCalled();
    autoSave = true;
  });

  it('is saved once written, if it still shows what was written', async () => {
    open('edited');
    await saveFile('s', 'a.txt', 'edited');
    expect(koda.fileWrite).toHaveBeenCalledTimes(1);
    expect(keptFiles.get('s')).toMatchObject({ saved: 'saved', base: 'edited', stale: false });
    // Typed on while it saved: still unsaved, for the save after.
    open('edited');
    const saving = saveFile('s', 'a.txt', 'edited');
    keptFiles.set('s', (v) => ({ ...v, file: { ...v.file!, text: 'edited more' }, saved: 'unsaved' }));
    await saving;
    expect(keptFiles.get('s')).toMatchObject({ saved: 'unsaved', base: 'edited' });
  });

  it("keeps the file's line ends, and edits not saved by hand, when its tab closes", async () => {
    keptFiles.set('s', (v) => ({ ...v, file: { path: 'a.txt', text: 'one!\ntwo\n', readOnly: null }, base: 'one\r\ntwo\r\n', saved: 'unsaved' }));
    await saveFile('s', 'a.txt', 'one!\ntwo\n');
    expect(koda.fileWrite).toHaveBeenLastCalledWith({ threadId: 's', path: 'a.txt', text: 'one!\r\ntwo\r\n', base: 'one\r\ntwo\r\n' });
    expect(keptFiles.get('s')).toMatchObject({ saved: 'saved', base: 'one!\r\ntwo\r\n' });
    // A file with both keeps the editor's.
    expect(withLineEnds('a\nb\n', 'a\r\nb\n')).toBe('a\nb\n');
    // A save waiting as the tab closes goes with them, too, and not over a newer file.
    const tab = (tabs: 'files'[]) => updatePanel('s', (p) => ({ ...p, side: { ...p.side, tabs } }));
    tab(['files']);
    keptFiles.set('s', (v) => ({ ...v, file: { ...v.file!, text: 'two!\n' }, saved: 'unsaved' }));
    saveLater('s', 'a.txt', 'two!\n');
    tab([]);
    expect(koda.fileWrite).toHaveBeenLastCalledWith({ threadId: 's', path: 'a.txt', text: 'two!\r\n', base: 'one!\r\ntwo\r\n' });
    await settled();
    expect(keptFiles.get('s').file).toBeNull();
    // One that can't be written keeps its edits.
    tab(['files']);
    open('not writable');
    koda.fileWrite.mockRejectedValueOnce(new Error('read-only'));
    await saveFile('s', 'a.txt', 'not writable');
    tab([]);
    expect(keptFiles.get('s').file?.text).toBe('not writable');
    // With auto save off nothing waits: the edits are there when the tab opens again.
    tab(['files']);
    open('by hand');
    tab([]);
    expect(keptFiles.get('s')).toMatchObject({ file: { text: 'by hand' }, saved: 'unsaved' });
  });

  it('saves the last edits after a save under way when its tab closes', async () => {
    const tab = (tabs: 'files'[]) => updatePanel('s', (p) => ({ ...p, side: { ...p.side, tabs } }));
    tab(['files']);
    open('one');
    let written!: (ok: boolean) => void;
    koda.fileWrite.mockImplementationOnce(() => new Promise<boolean>((resolve) => (written = resolve)));
    void saveFile('s', 'a.txt', 'one');
    keptFiles.set('s', (v) => ({ ...v, file: { ...v.file!, text: 'one two' }, saved: 'unsaved' }));
    saveLater('s', 'a.txt', 'one two');
    tab([]);
    written(true);
    await settled();
    expect(koda.fileWrite).toHaveBeenLastCalledWith({ threadId: 's', path: 'a.txt', text: 'one two', base: 'one' });
    expect(keptFiles.get('s').file).toBeNull();
  });

  it('leaves a pane whose tab closed alone', async () => {
    open('edited');
    keptFiles.drop('s');
    await saveFile('s', 'a.txt', 'edited');
    expect(keptFiles.get('s').file).toBeNull();
  });

  it('saves only over the text the edits were made against, and says when the disk changed under them', async () => {
    open('edited');
    await saveFile('s', 'a.txt', 'edited');
    expect(koda.fileWrite).toHaveBeenCalledWith({ threadId: 's', path: 'a.txt', text: 'edited', base: 'on disk' });
    // The model wrote the file first: not written over, and the pane asks.
    open('edited');
    koda.fileWrite.mockResolvedValueOnce(false);
    expect(await saveFile('s', 'a.txt', 'edited')).toBe(false);
    expect(keptFiles.get('s')).toMatchObject({ stale: true, saved: 'unsaved', base: 'on disk' });
    // While it asks, no save goes, auto save's or Cmd+S's.
    keptFiles.set('s', (v) => ({ ...v, file: { ...v.file!, text: 'edited more' } }));
    koda.fileWrite.mockClear();
    expect(await saveFile('s', 'a.txt', 'edited more')).toBe(false);
    expect(koda.fileWrite).not.toHaveBeenCalled();
    // Its Save writes over what is there.
    expect(await saveFile('s', 'a.txt', 'edited more', { over: true })).toBe(true);
    expect(koda.fileWrite).toHaveBeenCalledWith({ threadId: 's', path: 'a.txt', text: 'edited more' });
    expect(keptFiles.get('s')).toMatchObject({ stale: false, saved: 'saved', base: 'edited more' });
  });

  it('saves what auto save holds before another file opens', async () => {
    vi.useFakeTimers();
    try {
      open('typed');
      saveLater('s', 'a.txt', 'typed');
      // Another file, at once: the edits are written first, once.
      expect(await flushSave('s', true)).toBe(true);
      expect(koda.fileWrite).toHaveBeenCalledTimes(1);
      expect(koda.fileWrite).toHaveBeenCalledWith(expect.objectContaining({ path: 'a.txt', text: 'typed' }));
      await vi.advanceTimersByTimeAsync(5_000);
      expect(koda.fileWrite).toHaveBeenCalledTimes(1);
      // Edits that can't be written (the disk changed) keep the file open.
      open('typed again');
      koda.fileWrite.mockResolvedValueOnce(false);
      saveLater('s', 'a.txt', 'typed again');
      expect(await flushSave('s', true)).toBe(false);
      expect(keptFiles.get('s').stale).toBe(true);
      // With auto save off, nothing is held to write.
      expect(await flushSave('s', false)).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('opening the next file', () => {
  const texts: Record<string, string> = { 'a.md': 'a\r\n', 'b.md': 'b\n', 'c.md': 'c\n' };
  /** The reads that wait, by path, until the test lets them go. */
  let reads: Array<{ path: string; go(): void }> = [];
  let held = false;
  const go = (path: string) => reads.splice(reads.findIndex((r) => r.path === path), 1)[0].go();
  let n = 0;
  const thread = () => `opening-${n++}`;
  const open = (id: string, path: string, options: { discard?: boolean; to?: number; heading?: string | null } = {}, auto = true) =>
    openFile(id, { path, to: options.to, heading: options.heading }, { autoSave: auto, discard: options.discard });
  const back = (id: string) => {
    const to = stepTo(id, -1)!;
    return open(id, to.path, to);
  };
  const type = (id: string, text: string) => keptFiles.set(id, (v) => ({ ...v, file: { ...v.file!, text }, saved: 'unsaved' }));
  const shown = (id: string) => {
    const { file, visits, at } = keptFiles.get(id);
    return { open: file?.path, at: visits[at]?.path };
  };

  beforeEach(() => {
    reads = [];
    held = false;
    koda.fileRead.mockImplementation(async (target: unknown) => {
      const { path } = target as { path: string };
      if (held) await new Promise<void>((resolve) => reads.push({ path, go: resolve }));
      if (!(path in texts)) throw new Error(`ENOENT: no such file, ${path}`);
      return { path, text: texts[path], readOnly: null };
    });
  });

  it('writes what was typed while it was read, over the text it was typed against', async () => {
    const id = thread();
    await open(id, 'a.md');
    held = true;
    const opening = open(id, 'b.md');
    await settled();
    type(id, 'a\ntyped\n');
    go('b.md');
    expect(await opening).toEqual({ opened: true });
    expect(koda.fileWrite.mock.calls).toEqual([[{ threadId: id, path: 'a.md', text: 'a\r\ntyped\r\n', base: 'a\r\n' }]]);
    expect(shown(id)).toEqual({ open: 'b.md', at: 'b.md' });
  });

  it('writes what was typed during that write too, and nothing once it has left', async () => {
    const id = thread();
    await open(id, 'a.md');
    held = true;
    const opening = open(id, 'b.md');
    await settled();
    const typed = (text: string) => {
      type(id, text);
      saveLater(id, 'a.md', text);
    };
    typed('x');
    // More comes with each of the first two writes; the last of it as the write is under way.
    let writes = 0;
    koda.fileWrite.mockImplementation(async () => {
      writes++;
      if (writes < 3) typed('x'.repeat(writes + 1));
      return true;
    });
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    try {
      go('b.md');
      expect(await opening).toEqual({ opened: true });
      await vi.advanceTimersByTimeAsync(5_000);
    } finally {
      vi.useRealTimers();
      koda.fileWrite.mockImplementation(async () => true);
    }
    const sent = koda.fileWrite.mock.calls.map(([target]) => target as { text: string; base?: string });
    expect(sent.map((w) => w.text)).toEqual(['x', 'xx', 'xxx']);
    expect(sent.every((w) => w.base !== undefined)).toBe(true);
    expect(shown(id)).toEqual({ open: 'b.md', at: 'b.md' });
  });

  it('keeps nothing for a thread that went while its file was read', async () => {
    const id = thread();
    await open(id, 'a.md');
    held = true;
    const opening = open(id, 'b.md');
    await settled();
    forgetPanel(id);
    go('b.md');
    expect(await opening).toEqual({ opened: false });
    expect(keptFiles.get(id).file).toBeNull();
  });

  it('asks about it with auto save off, and stays', async () => {
    const id = thread();
    await open(id, 'a.md', {}, false);
    held = true;
    const opening = open(id, 'b.md', {}, false);
    await settled();
    type(id, 'typed');
    go('b.md');
    expect(await opening).toEqual({ opened: false });
    expect(keptFiles.get(id)).toMatchObject({ file: { path: 'a.md', text: 'typed' }, saved: 'unsaved', leaving: { path: 'b.md' } });
    expect(koda.fileWrite).not.toHaveBeenCalled();
    // Discard lets go of what was there when it was clicked.
    held = false;
    expect(await open(id, 'b.md', { discard: true }, false)).toEqual({ opened: true });
    expect(shown(id)).toEqual({ open: 'b.md', at: 'b.md' });
  });

  it('goes back one file for each press, however long the reads take', async () => {
    const id = thread();
    for (const path of ['a.md', 'b.md', 'c.md']) await open(id, path);
    held = true;
    const first = back(id);
    const second = back(id);
    await settled();
    go('a.md');
    await second;
    go('b.md');
    await first;
    expect(shown(id)).toEqual({ open: 'a.md', at: 'a.md' });
    expect(stepTo(id, -1)).toBeNull();
    expect(stepTo(id, 1)?.path).toBe('b.md');
  });

  it('passes by a file that is gone, but keeps one that only could not be read', async () => {
    const id = thread();
    texts['gone.md'] = 'x';
    for (const path of ['a.md', 'gone.md', 'c.md']) await open(id, path);
    koda.fileRead.mockRejectedValueOnce(new Error('Koda is not connected'));
    expect(await back(id)).toEqual({ opened: false, error: 'Koda is not connected' });
    expect(stepTo(id, -1)?.path).toBe('gone.md');
    delete texts['gone.md'];
    expect((await back(id)).error).toMatch(/ENOENT/);
    expect(shown(id)).toEqual({ open: 'c.md', at: 'c.md' });
    await back(id);
    expect(shown(id)).toEqual({ open: 'a.md', at: 'a.md' });
  });

  it('opens a file still being read when the one picked after it fails', async () => {
    const id = thread();
    await open(id, 'a.md');
    held = true;
    const slow = open(id, 'b.md');
    const missing = open(id, 'nope.md');
    await settled();
    go('nope.md');
    expect((await missing).opened).toBe(false);
    go('b.md');
    await slow;
    expect(shown(id)).toEqual({ open: 'b.md', at: 'b.md' });
  });

  it('goes to a heading of the open file though it has edits, on the page', async () => {
    const id = thread();
    await open(id, 'a.md', {}, false);
    type(id, 'typed');
    keptFiles.set(id, (v) => ({ ...v, source: true }));
    expect(await open(id, 'a.md', { heading: 'Two' }, false)).toEqual({ opened: true });
    const { file, source, visits, at } = keptFiles.get(id);
    expect([file!.text, source, visits[at].heading]).toEqual(['typed', false, 'Two']);
  });
});
