// The side chat: the main process forks the thread with Codex's side
// instructions and deletes only the forks it made; the page puts Codex's
// boundary ahead of the first question, and draws it without.
import { describe, expect, it } from 'vitest';
import { SIDE_NOT_STARTED, SideChats, sideInstructions } from '../src/main/side-chat';
import { SIDE_BOUNDARY, SIDE_DEVELOPER_INSTRUCTIONS } from '../src/protocol/side.gen';
import { withBoundary } from '../src/renderer/sideChat';
import { withoutBoundary } from '../src/renderer/transcript';

function server(options: { preview?: string; developer?: string } = {}) {
  const asked: Array<{ method: string; params: unknown }> = [];
  let n = 0;
  return {
    asked,
    forks: () => asked.filter((a) => a.method === 'thread/fork'),
    request: async (method: string, params: unknown) => {
      asked.push({ method, params });
      if (method === 'thread/read') return { thread: { preview: options.preview ?? 'Where are the retries set?' } };
      if (method === 'config/read') return { config: { developer_instructions: options.developer } };
      return method === 'thread/fork' ? { thread: { id: `side-${++n}` } } : {};
    },
  };
}

describe('side chats in the main process', () => {
  it('forks the thread, ephemeral and with the side instructions', async () => {
    const chats = new SideChats();
    const deps = server();
    const forked = (await chats.start(deps, { threadId: 'main' })) as { thread: { id: string } };
    expect(forked.thread.id).toBe('side-1');
    expect(deps.forks()[0]).toEqual({
      method: 'thread/fork',
      params: { threadId: 'main', ephemeral: true, config: { developer_instructions: SIDE_DEVELOPER_INSTRUCTIONS } },
    });
    expect(chats.parentOf('side-1')).toBe('main');
    await expect(chats.start(deps, { threadId: '' })).rejects.toThrow(/refused/);
    await expect(chats.start(deps, null)).rejects.toThrow(/refused/);
  });

  it("keeps the user's developer instructions, the side ones after them, as Codex's client does", async () => {
    const chats = new SideChats();
    const deps = server({ developer: 'Answer in haiku.' });
    await chats.start(deps, { threadId: 'main' });
    const params = deps.forks()[0].params as { config: { developer_instructions: string } };
    expect(params.config.developer_instructions).toBe(`Answer in haiku.\n\n${SIDE_DEVELOPER_INSTRUCTIONS}`);
    expect(sideInstructions('  ')).toBe(SIDE_DEVELOPER_INSTRUCTIONS);
  });

  it("is refused before the thread's first message, as Codex's /side is", async () => {
    const chats = new SideChats();
    const deps = server({ preview: '' });
    await expect(chats.start(deps, { threadId: 'main' })).rejects.toThrow(SIDE_NOT_STARTED);
    expect(deps.forks()).toEqual([]);
    expect(chats.size).toBe(0);
  });

  it('deletes only the side chats it made, and all of them on quitting', async () => {
    const chats = new SideChats();
    const deps = server();
    await chats.start(deps, { threadId: 'main' });
    await chats.start(deps, { threadId: 'other' });
    await expect(chats.close(deps, { threadId: 'main' })).rejects.toThrow(/refused/);
    await chats.close(deps, { threadId: 'side-1' });
    expect(deps.asked.at(-1)).toEqual({ method: 'thread/delete', params: { threadId: 'side-1' } });
    await expect(chats.close(deps, { threadId: 'side-1' })).rejects.toThrow(/refused/);
    await chats.closeAll(deps);
    expect(deps.asked.at(-1)).toEqual({ method: 'thread/delete', params: { threadId: 'side-2' } });
    expect(chats.size).toBe(0);
  });

  it('deletes a thread’s side chats when it is archived or deleted, and only its', async () => {
    const chats = new SideChats();
    const deps = server();
    await chats.start(deps, { threadId: 'main' });
    await chats.start(deps, { threadId: 'other' });
    await chats.closeThread(deps, 'main');
    expect(deps.asked.filter((a) => a.method === 'thread/delete')).toEqual([{ method: 'thread/delete', params: { threadId: 'side-1' } }]);
    expect(chats.size).toBe(1);
    expect(chats.parentOf('side-2')).toBe('other');
  });
});

describe("the side chat's boundary", () => {
  it("goes ahead of the first question's text, and isn't drawn", () => {
    const sent = withBoundary([{ type: 'text', text: 'Which file holds the retries?' }]);
    expect(sent).toEqual([{ type: 'text', text: `${SIDE_BOUNDARY}\n\nWhich file holds the retries?` }]);
    expect(withoutBoundary((sent[0] as { text: string }).text)).toBe('Which file holds the retries?');
    expect(withoutBoundary('Plain prompt')).toBe('Plain prompt');
    // An image alone still gets it, as text ahead.
    const image = withBoundary([{ type: 'localImage', path: '/tmp/x.png' }]);
    expect(image[0]).toEqual({ type: 'text', text: SIDE_BOUNDARY });
  });
});
