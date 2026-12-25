// Attaching to a prompt: what the page sends (`renderer/attach.ts`) and what
// the main process hands it (`main/attachments.ts`).
import { describe, expect, it } from 'vitest';
import {
  type AttachmentDeps,
  droppedFiles,
  MAX_PASTE_BYTES,
  pastedImage,
  thumbnail,
  pickFiles,
  searchFiles,
  Vouched,
  vouchImagesIn,
} from '../src/main/attachments';
import { atQuery, inputFor, mentionText, withMention } from '../src/renderer/attach';

describe('a prompt with attachments', () => {
  const image = { path: '/tmp/koda-app-pasted/pasted-1.png', name: 'Pasted image', kind: 'image' as const };
  const notes = { path: '/w/notes.md', name: 'notes.md', kind: 'file' as const };

  it('sends the text, the files @ still names, then what was attached', () => {
    const mentions = [
      { relative: 'src/main.rs', path: '/w/koda/src/main.rs' },
      { relative: 'src/gone.rs', path: '/w/koda/src/gone.rs' },
    ];
    expect(inputFor('look at @src/main.rs', [image, notes], mentions)).toEqual([
      { type: 'text', text: 'look at @src/main.rs', typed: true },
      { type: 'mention', name: 'src/main.rs', path: '/w/koda/src/main.rs' },
      { type: 'localImage', path: '/tmp/koda-app-pasted/pasted-1.png' },
      { type: 'mention', name: 'notes.md', path: '/w/notes.md' },
    ]);
  });

  it('goes with attachments alone, and sends a file once', () => {
    expect(inputFor('', [notes, notes], [])).toEqual([{ type: 'mention', name: 'notes.md', path: '/w/notes.md' }]);
    expect(inputFor('', [], [])).toEqual([]);
    // A file both mentioned and attached goes once, as the mention.
    expect(inputFor('@notes.md', [notes], [{ relative: 'notes.md', path: '/w/notes.md' }])).toHaveLength(2);
  });

  it('counts a mention only while its whole path is in the text', () => {
    const mention = [{ relative: 'src/a.rs', path: '/w/src/a.rs' }];
    expect(inputFor('see @src/a.rs.', [], mention)).toHaveLength(2);
    expect(inputFor('(@src/a.rs)', [], mention)).toHaveLength(2);
    expect(inputFor('see @src/a.rsx', [], mention)).toHaveLength(1);
    expect(inputFor('see @src/a.rs/b', [], mention)).toHaveLength(1);
    expect(inputFor('see @src/a.rs.bak', [], mention)).toHaveLength(1);
    expect(inputFor('see src/a.rs', [], mention)).toHaveLength(1);
  });

  it('finds the @ word at the cursor', () => {
    expect(atQuery('look at @src/ma', 15)).toEqual({ start: 8, query: 'src/ma' });
    expect(atQuery('@', 1)).toEqual({ start: 0, query: '' });
    expect(atQuery('mail me@example.com', 19)).toBeNull();
    expect(atQuery('look at @src now', 16)).toBeNull();
    expect(atQuery('@"my file', 9)).toBeNull();
  });

  it('puts the picked path where the @ word was, quoted when it has a space', () => {
    expect(withMention('look at @ma please', 8, 11, 'src/main.rs')).toEqual({
      text: 'look at @src/main.rs please',
      cursor: 21,
    });
    expect(withMention('@ma', 0, 3, 'docs/my notes.md')).toEqual({ text: '@"docs/my notes.md" ', cursor: 20 });
    // The rest of a word the cursor was inside goes too.
    expect(withMention('@mai.rs!', 0, 2, 'src/main.rs').text).toBe('@src/main.rs ');
    expect(mentionText('a"b c')).toBe('@a"b c');
  });
});

function deps(files: Record<string, 'file' | 'folder'>, answers: Record<string, unknown> = {}) {
  const written: Array<[string, number]> = [];
  const asked: Array<[string, unknown]> = [];
  const all: AttachmentDeps = {
    request: async (method, params) => {
      asked.push([method, params]);
      if (method in answers) return answers[method];
      throw new Error(`unexpected ${method}`);
    },
    pickFiles: async () => Object.keys(files),
    kindOf: async (p) => files[p] ?? null,
    writeFile: async (p, bytes) => void written.push([p, bytes.length]),
    pasteFolder: '/tmp/koda-app-pasted',
    thumbnail: async (p) => `data:image/png;base64,${p}`,
  };
  return { all, written, asked };
}

describe('what the main process hands the page', () => {
  it('vouches for what the user picked or dropped, and says what each is', async () => {
    const { all } = deps({ '/w/a.png': 'file', '/w/b.rs': 'file', '/w/docs': 'folder' });
    const vouched = new Vouched();
    expect(await pickFiles(all, vouched)).toEqual([
      { path: '/w/a.png', name: 'a.png', kind: 'image' },
      { path: '/w/b.rs', name: 'b.rs', kind: 'file' },
      { path: '/w/docs', name: 'docs', kind: 'folder' },
    ]);
    expect(['/w/a.png', '/w/b.rs', '/w/docs'].every((p) => vouched.has(p))).toBe(true);
    expect(vouched.has('/w/other')).toBe(false);
  });

  it('drops what is not a file here, and a File the page made', async () => {
    const { all } = deps({ '/w/a.rs': 'file' });
    const vouched = new Vouched();
    // The preload sends "" for a File the system didn't put in the drop.
    expect(await droppedFiles(all, vouched, ['', '/w/a.rs', '/w/missing', 'relative.rs', 7])).toEqual([
      { path: '/w/a.rs', name: 'a.rs', kind: 'file' },
    ]);
    expect(vouched.has('/w/missing')).toBe(false);
    await expect(droppedFiles(all, vouched, '/w/a.rs')).rejects.toThrow('refused');
  });

  it('saves a pasted image under a name of its own, and refuses anything else', async () => {
    const { all, written } = deps({});
    const vouched = new Vouched();
    const saved = await pastedImage(all, vouched, { type: 'image/png', bytes: new Uint8Array([1, 2, 3]) });
    expect(saved.kind).toBe('image');
    expect(saved.path).toMatch(/^\/tmp\/koda-app-pasted\/pasted-[0-9a-f-]+\.png$/);
    expect(vouched.has(saved.path)).toBe(true);
    expect(written).toEqual([[saved.path, 3]]);
    for (const sent of [
      { type: 'image/svg+xml', bytes: new Uint8Array([1]) },
      { type: 'text/plain', bytes: new Uint8Array([1]) },
      { type: 'image/png', bytes: new Uint8Array() },
      { type: 'image/png', bytes: 'AAAA' },
      { type: 'image/png', bytes: new Uint8Array(MAX_PASTE_BYTES + 1) },
      null,
    ]) {
      await expect(pastedImage(all, vouched, sent), JSON.stringify(sent)?.slice(0, 40)).rejects.toThrow('refused');
    }
  });

  it('makes a thumbnail only of an attached image', async () => {
    const { all } = deps({ '/w/a.png': 'file', '/w/b.rs': 'file' });
    const vouched = new Vouched();
    await pickFiles(all, vouched);
    expect(await thumbnail(all, vouched, '/w/a.png')).toBe('data:image/png;base64,/w/a.png');
    for (const sent of ['/w/b.rs', '/w/other.png', '/etc/passwd', 7, null]) {
      await expect(thumbnail(all, vouched, sent), String(sent)).rejects.toThrow('refused');
    }
  });

  it('makes a thumbnail of an image a transcript the server sent carries, after a restart', async () => {
    const { all } = deps({ '/w/old.png': 'file', '/w/other.png': 'file' });
    const vouched = new Vouched();
    vouchImagesIn(vouched, {
      data: [{ items: [{ type: 'userMessage', content: [{ type: 'text', text: 'look' }, { type: 'localImage', path: '/w/old.png' }] }] }],
    });
    expect(await thumbnail(all, vouched, '/w/old.png')).toBe('data:image/png;base64,/w/old.png');
    await expect(thumbnail(all, vouched, '/w/other.png')).rejects.toThrow('refused');
  });

  it('vouches only the images of a user message, not an image named elsewhere', () => {
    const vouched = new Vouched();
    vouchImagesIn(vouched, {
      data: [{ type: 'agentMessage', text: 'see', content: [{ type: 'localImage', path: '/w/agent.png' }] }],
    });
    expect(vouched.has('/w/agent.png')).toBe(false);
  });

  it("searches the session's folder for @, and vouches for what it found", async () => {
    const { all, asked } = deps(
      {},
      {
        'session/read': { session: { cwd: '/w/koda' } },
        fuzzyFileSearch: {
          files: [
            { root: '/w/koda', path: 'src/main.rs', match_type: 'file', file_name: 'main.rs', score: 9, indices: [4, 5] },
            { root: '/w/koda', path: 'src', match_type: 'directory', file_name: 'src', score: 3, indices: null },
          ],
        },
      },
    );
    const vouched = new Vouched();
    const found = await searchFiles(all, vouched, new Set(), { sessionId: 's1', query: 'main', box: 'b1' });
    expect(found).toEqual([
      { path: '/w/koda/src/main.rs', name: 'main.rs', kind: 'file', relative: 'src/main.rs', indices: [4, 5] },
      { path: '/w/koda/src', name: 'src', kind: 'folder', relative: 'src', indices: [] },
    ]);
    expect(vouched.has('/w/koda/src/main.rs')).toBe(true);
    expect(asked[1]).toEqual(['fuzzyFileSearch', { query: 'main', roots: ['/w/koda'], cancellationToken: 'app-b1' }]);
  });

  it("searches a new session's folder only when the user picked it or a session has it", async () => {
    const empty = { 'session/list': { data: [] }, fuzzyFileSearch: { files: [] } };
    const { all } = deps({}, empty);
    const vouched = new Vouched();
    await expect(searchFiles(all, vouched, new Set(['/w/picked']), { folder: '/w/picked', query: 'a' })).resolves.toEqual([]);
    await expect(searchFiles(all, vouched, new Set(), { folder: '/', query: 'a' })).rejects.toThrow('refused');
    await expect(searchFiles(all, vouched, new Set(), { query: 'a' })).rejects.toThrow('refused');
    await expect(searchFiles(all, vouched, new Set(['/w/picked']), { folder: '/w/picked', query: 7 })).rejects.toThrow(
      'refused',
    );
  });
});
