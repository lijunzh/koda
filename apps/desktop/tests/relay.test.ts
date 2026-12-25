// What the page may ask the server for.
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { RELAYED_METHODS, refusal } from '../src/main/relay';

const schema = JSON.parse(
  readFileSync(path.join(__dirname, '../../../docs/src/protocol-schema.json'), 'utf8'),
) as { methods: Record<string, unknown> };

describe('relay', () => {
  it('lets the page read sessions and drive a running turn', () => {
    expect(refusal('session/list', {})).toBeNull();
    expect(refusal('session/list', undefined)).toBeNull();
    expect(refusal('turn/interrupt', { sessionId: 's' })).toBeNull();
    // The Context card: a read.
    expect(refusal('session/context/read', { sessionId: 's' })).toBeNull();
  });

  it('lets the page archive a session and bring it back: both are undone by the other', () => {
    expect(refusal('session/archive', { sessionId: 's' })).toBeNull();
    // Discarding a worktree's changes is the main process's to confirm.
    expect(refusal('session/archive', { sessionId: 's', discardWorktreeChanges: true })).not.toBeNull();
    expect(refusal('session/unarchive', { sessionId: 's' })).toBeNull();
    // The `/mcp` dialog's Reconnect and Sign out.
    expect(refusal('config/mcpServer/reload', {})).toBeNull();
    expect(refusal('mcpServer/oauth/logout', { name: 'linear' })).toBeNull();
    // Sign-in goes through the main process, which opens the page itself.
    expect(refusal('mcpServer/oauth/login', { name: 'linear' })).not.toBeNull();
    expect(refusal('session/delete', { sessionId: 's' })).toMatch(/isn't open to the page/);
  });

  it("keeps the server's settings, keys and lifetime away from the page", () => {
    for (const method of [
      'config/batchWrite',
      'config/read',
      'modelProvider/apiKey/set',
      'webSearch/apiKey/set',
      'mcpServer/oauth/login',
      'session/delete',
      'feedback/save',
      'serve/stop',
      'initialize',
    ]) {
      expect(refusal(method, {}), method).toMatch(/isn't open to the page/);
    }
  });

  it('refuses what later steps add with their checks', () => {
    // Each needs a check of its parameters first (a folder, a mode, a config).
    for (const method of ['session/start']) {
      expect(refusal(method, {}), method).not.toBeNull();
    }
  });

  it('refuses a model list from another address, which would carry the stored key there', () => {
    expect(refusal('model/list', {})).toBeNull();
    expect(refusal('model/list', { modelProvider: 'anthropic' })).toBeNull();
    expect(refusal('model/list', { baseUrl: 'https://example.com/v1' })).toMatch(/baseUrl/);
  });

  it('tells the page whether WebSearch has a key, never the key', () => {
    expect(refusal('webSearch/apiKey/read', {})).toBeNull();
    for (const method of ['modelProvider/apiKey/remove', 'webSearch/apiKey/remove']) {
      expect(refusal(method, {}), method).toMatch(/isn't open to the page/);
    }
  });

  it("opens a session by its id alone: its folder and what it runs with are not the page's to choose", () => {
    expect(refusal('session/resume', { sessionId: 's1' })).toBeNull();
    expect(refusal('session/resume', {})).toMatch(/sessionId/);
    expect(refusal('session/resume', { sessionId: 's1', cwd: '/' })).toMatch(/cwd/);
    expect(refusal('session/resume', { sessionId: 's1', config: { mode: 'auto' } })).toMatch(/config/);
    expect(refusal('session/resume', { sessionId: 's1', baseUrl: 'https://x' })).toMatch(/baseUrl/);
  });

  it('searches what was said in sessions, by a term, in the list or the archive', () => {
    expect(refusal('session/search', { searchTerm: 'retry budget' })).toBeNull();
    expect(refusal('session/search', { searchTerm: 'retry', archived: true, limit: 25, sortKey: 'updated_at' })).toBeNull();
    expect(refusal('session/search', {})).toMatch(/needs a searchTerm/);
    expect(refusal('session/search', { searchTerm: 7 })).toMatch(/needs a searchTerm/);
    expect(refusal('session/search', { searchTerm: 'retry', includeToolOutput: true })).toMatch(/not includeToolOutput/);
    expect(refusal('session/search', { searchTerm: 'retry', cwd: '/' })).toMatch(/not cwd/);
  });

  it('sends a typed prompt, and nothing that would raise the turn or reach outside the session', () => {
    const text = [{ type: 'text', text: 'hello' }];
    expect(refusal('turn/start', { sessionId: 's', input: text })).toBeNull();
    expect(refusal('turn/steer', { sessionId: 's', expectedTurnId: 't', input: text })).toBeNull();
    expect(refusal('turn/start', { sessionId: 's', input: text, mode: 'auto' })).toMatch(/mode/);
    expect(refusal('turn/start', { sessionId: 's', input: text, outputSchema: {} })).toMatch(/outputSchema/);
    expect(refusal('turn/start', { sessionId: 's', input: [] })).toMatch(/input/);
    expect(refusal('turn/start', { sessionId: 's', input: [{ type: 'mention', path: '/etc/passwd', name: 'p' }] })).toMatch(
      /only files the app picked/,
    );
    expect(refusal('turn/start', { input: text })).toMatch(/sessionId/);
  });

  it('attaches only files the main process handed the page', () => {
    const vouched = new Set(['/w/koda/src/main.rs', '/tmp/koda-app-pasted/pasted-1.png']);
    const attachable = { has: (p: unknown) => typeof p === 'string' && vouched.has(p) };
    const start = (...input: unknown[]) => refusal('turn/start', { sessionId: 's', input }, attachable);
    const text = { type: 'text', text: 'look' };
    expect(start(text, { type: 'mention', name: 'main.rs', path: '/w/koda/src/main.rs' })).toBeNull();
    expect(start(text, { type: 'localImage', path: '/tmp/koda-app-pasted/pasted-1.png' })).toBeNull();
    expect(
      refusal('turn/steer', { sessionId: 's', expectedTurnId: 't', input: [{ type: 'mention', name: 'm', path: '/w/koda/src/main.rs' }] }, attachable),
    ).toBeNull();
    // Anything else the page names, however it is spelled.
    expect(start(text, { type: 'mention', name: 'id', path: '/Users/me/.ssh/id_ed25519' })).toMatch(/only files the app/);
    expect(start(text, { type: 'localImage', path: '/w/koda/src/../../../etc/hosts' })).toMatch(/only files the app/);
    expect(start(text, { type: 'mention', name: 'm', path: 'src/main.rs' })).toMatch(/only files the app/);
    // A skill picked with `/` or `$`: the server loads it by name and never reads the path.
    expect(start(text, { type: 'skill', name: 'pdf', path: '/w/SKILL.md' })).toBeNull();
    expect(start({ type: 'skill', name: 'pdf' })).toMatch(/a skill part is name and path/);
    expect(start({ type: 'skill', name: 'pdf', path: '', extra: 1 })).toMatch(/a skill part is name and path/);
    // Parts the page doesn't send at all: an inline image, extra fields.
    expect(start({ type: 'image', url: 'data:image/png;base64,AA' })).toMatch(/text, attached files and skills/);
    expect(start({ type: 'text', text: 'x', text_elements: [] })).toMatch(/a text part is its text/);
    // Whether the user typed the text goes with it.
    expect(start({ type: 'text', text: 'x', typed: true })).toBeNull();
    expect(start({ type: 'text', text: 'x', typed: 'yes' })).toMatch(/a text part is its text/);
    expect(start({ type: 'mention', path: '/w/koda/src/main.rs' })).toMatch(/name and path/);
    expect(start({ type: 'localImage', path: '/tmp/koda-app-pasted/pasted-1.png', detail: 'high' })).toMatch(/path/);
    // With nothing vouched for, as before attachments: text only.
    expect(refusal('turn/start', { sessionId: 's', input: [{ type: 'mention', name: 'm', path: '/w/koda/src/main.rs' }] })).toMatch(
      /only files the app/,
    );
  });

  it('refuses what is not a method and params that are not an object', () => {
    expect(refusal(42, {})).not.toBeNull();
    expect(refusal('session/list', [])).not.toBeNull();
    expect(refusal('session/list', 'x')).not.toBeNull();
  });

  it("names only methods Koda's protocol has", () => {
    for (const method of RELAYED_METHODS) {
      expect(schema.methods, method).toHaveProperty([method]);
    }
  });
});
