// The side chat: the main process forks the session with Codex's side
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
    forks: () => asked.filter((a) => a.method === 'session/fork'),
    request: async (method: string, params: unknown) => {
      asked.push({ method, params });
      if (method === 'session/read') return { session: { preview: options.preview ?? 'Where are the retries set?' } };
      if (method === 'config/read') return { config: { developer_instructions: options.developer } };
      return method === 'session/fork' ? { session: { id: `side-${++n}` } } : {};
    },
  };
}

describe('side chats in the main process', () => {
  it('forks the session, ephemeral and with the side instructions', async () => {
    const chats = new SideChats();
    const deps = server();
    const forked = (await chats.start(deps, { sessionId: 'main' })) as { session: { id: string } };
    expect(forked.session.id).toBe('side-1');
    expect(deps.forks()[0]).toEqual({
      method: 'session/fork',
      params: { sessionId: 'main', ephemeral: true, config: { developer_instructions: SIDE_DEVELOPER_INSTRUCTIONS } },
    });
    expect(chats.parentOf('side-1')).toBe('main');
    await expect(chats.start(deps, { sessionId: '' })).rejects.toThrow(/refused/);
    await expect(chats.start(deps, null)).rejects.toThrow(/refused/);
  });

  it("keeps the user's developer instructions, the side ones after them, as Codex's client does", async () => {
    const chats = new SideChats();
    const deps = server({ developer: 'Answer in haiku.' });
    await chats.start(deps, { sessionId: 'main' });
    const params = deps.forks()[0].params as { config: { developer_instructions: string } };
    expect(params.config.developer_instructions).toBe(`Answer in haiku.\n\n${SIDE_DEVELOPER_INSTRUCTIONS}`);
    expect(sideInstructions('  ')).toBe(SIDE_DEVELOPER_INSTRUCTIONS);
  });

  it("is refused before the session's first message, as Codex's /side is", async () => {
    const chats = new SideChats();
    const deps = server({ preview: '' });
    await expect(chats.start(deps, { sessionId: 'main' })).rejects.toThrow(SIDE_NOT_STARTED);
    expect(deps.forks()).toEqual([]);
    expect(chats.size).toBe(0);
  });

  it('deletes only the side chats it made, and all of them on quitting', async () => {
    const chats = new SideChats();
    const deps = server();
    await chats.start(deps, { sessionId: 'main' });
    await chats.start(deps, { sessionId: 'other' });
    await expect(chats.close(deps, { sessionId: 'main' })).rejects.toThrow(/refused/);
    await chats.close(deps, { sessionId: 'side-1' });
    expect(deps.asked.at(-1)).toEqual({ method: 'session/delete', params: { sessionId: 'side-1' } });
    await expect(chats.close(deps, { sessionId: 'side-1' })).rejects.toThrow(/refused/);
    await chats.closeAll(deps);
    expect(deps.asked.at(-1)).toEqual({ method: 'session/delete', params: { sessionId: 'side-2' } });
    expect(chats.size).toBe(0);
  });

  it('deletes a session’s side chats when it is archived or deleted, and only its', async () => {
    const chats = new SideChats();
    const deps = server();
    await chats.start(deps, { sessionId: 'main' });
    await chats.start(deps, { sessionId: 'other' });
    await chats.closeSession(deps, 'main');
    expect(deps.asked.filter((a) => a.method === 'session/delete')).toEqual([{ method: 'session/delete', params: { sessionId: 'side-1' } }]);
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
