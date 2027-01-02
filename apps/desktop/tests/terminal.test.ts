// The Terminal's shells from the main process: in the sandbox by default,
// outside it only once the user confirms; typing only into terminals this
// window opened; a thread archived or deleted takes its shells with it.
import { describe, expect, it } from 'vitest';
import { type TerminalDeps, Terminals } from '../src/main/terminal';
import { loadTerminalPrefs, outputFor, restartDescription } from '../src/renderer/TerminalPane';

function deps(confirm: boolean, sandbox = true) {
  const asked: Array<{ method: string; params: Record<string, unknown> }> = [];
  const exits: Array<[string, number | null]> = [];
  let finish!: (answer: unknown) => void;
  const d: TerminalDeps = {
    request: (method, params) => {
      asked.push({ method, params: params as Record<string, unknown> });
      if (method === 'thread/read') return Promise.resolve({ thread: { cwd: '/work/project' } });
      if (method === 'state/read') return Promise.resolve({ sandbox: { available: sandbox } });
      if (method === 'command/exec') return new Promise((resolve) => (finish = resolve));
      return Promise.resolve({});
    },
    isFolder: async () => true,
    reveal: () => {},
    openTerminal: async () => {},
    confirmUnsandboxed: async () => confirm,
    shell: '/bin/zsh',
    exited: (id, code) => exits.push([id, code]),
  };
  return { d, asked, exits, finish: (a: unknown) => finish(a) };
}

describe('terminals', () => {
  it('runs a login shell in the thread folder, in the sandbox, with no time limit', async () => {
    const { d, asked, exits, finish } = deps(false);
    const terminals = new Terminals();
    const opened = await terminals.start(d, { threadId: 's', size: { rows: 30, cols: 100 } });
    expect(opened).toEqual({ processId: 'terminal-1', folder: '/work/project', sandboxed: true });
    const exec = asked.find((a) => a.method === 'command/exec')!.params;
    expect(exec).toMatchObject({
      command: ['/bin/zsh', '-l'],
      processId: 'terminal-1',
      tty: true,
      disableTimeout: true,
      cwd: '/work/project',
      size: { rows: 30, cols: 100 },
    });
    expect(exec.sandboxPolicy).toBeUndefined();
    await terminals.write(d, { processId: 'terminal-1', data: 'ls\r' });
    expect(asked.at(-1)).toEqual({ method: 'command/exec/write', params: { processId: 'terminal-1', deltaBase64: 'bHMN' } });
    finish({ exitCode: 0 });
    await new Promise((r) => setTimeout(r, 0));
    expect(exits).toEqual([['terminal-1', 0]]);
    // Gone: no more typing into it.
    await expect(terminals.write(d, { processId: 'terminal-1', data: 'x' })).rejects.toThrow(/refused/);
  });

  it('opens one outside the sandbox only when the user confirms', async () => {
    const declined = deps(false);
    expect(await new Terminals().start(declined.d, { threadId: 's', unsandboxed: true })).toBeNull();
    expect(declined.asked.some((a) => a.method === 'command/exec')).toBe(false);
    const confirmed = deps(true);
    const opened = await new Terminals().start(confirmed.d, { threadId: 's', unsandboxed: true });
    expect(opened?.sandboxed).toBe(false);
    expect(confirmed.asked.find((a) => a.method === 'command/exec')!.params.sandboxPolicy).toEqual({ type: 'dangerFullAccess' });
  });

  it("refuses a terminal this window didn't open", async () => {
    const { d } = deps(false);
    const terminals = new Terminals();
    await expect(terminals.write(d, { processId: 'terminal-9', data: 'x' })).rejects.toThrow(/refused/);
    await expect(terminals.resize(d, { processId: 'terminal-9', size: { rows: 1, cols: 1 } })).rejects.toThrow(/refused/);
  });

  it('asks as well where Koda has no sandbox to open it in', async () => {
    const declined = deps(false, false);
    expect(await new Terminals().start(declined.d, { threadId: 's' })).toBeNull();
    const confirmed = deps(true, false);
    expect((await new Terminals().start(confirmed.d, { threadId: 's' }))?.sandboxed).toBe(false);
  });

  it('stops every shell when the page that opened them is gone', async () => {
    const { d, asked } = deps(false);
    const terminals = new Terminals();
    await terminals.start(d, { threadId: 's' });
    await terminals.start(d, { threadId: 's' });
    await terminals.closeAll(d);
    expect(asked.filter((a) => a.method === 'command/exec/terminate').map((a) => a.params)).toEqual([
      { processId: 'terminal-1' },
      { processId: 'terminal-2' },
    ]);
    await expect(terminals.write(d, { processId: 'terminal-1', data: 'x' })).rejects.toThrow(/refused/);
  });

  it('stops a thread’s shells when it is archived or deleted, and only its', async () => {
    const { d, asked } = deps(false);
    const terminals = new Terminals();
    await terminals.start(d, { threadId: 'a' });
    await terminals.start(d, { threadId: 'b' });
    await terminals.start(d, { threadId: 'a' });
    await terminals.closeThread(d, 'a');
    expect(asked.filter((a) => a.method === 'command/exec/terminate').map((a) => a.params)).toEqual([
      { processId: 'terminal-1' },
      { processId: 'terminal-3' },
    ]);
    await expect(terminals.write(d, { processId: 'terminal-1', data: 'x' })).rejects.toThrow(/refused/);
    await terminals.write(d, { processId: 'terminal-2', data: 'x' });
  });
});

describe("the terminal's page side", () => {
  it('takes its own output only', () => {
    const delta = (processId: string) => ({ jsonrpc: '2.0' as const, method: 'command/exec/outputDelta', params: { processId, deltaBase64: btoa('hi') } });
    expect(new TextDecoder().decode(outputFor(delta('a'), 'a')!)).toBe('hi');
    expect(outputFor(delta('b'), 'a')).toBeNull();
  });

  it('says what Restart opens, with a sandbox and without one', () => {
    expect(restartDescription(true)).toBe("A new shell in Koda's sandbox");
    expect(restartDescription(false)).toBe('A new shell');
  });

  it("starts with Claude's settings", () => {
    expect(loadTerminalPrefs({ getItem: () => null })).toEqual({ cursor: 'block', blink: true, copyOnSelect: false, scrollback: 10_000 });
  });
});
