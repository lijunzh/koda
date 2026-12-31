// What the page may ask the server for.
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { RELAYED_METHODS, refusal } from '../src/main/relay';
import { promptParts, unseen } from '../src/renderer/comments';
import { marked } from '../src/renderer/dictatedText';

const schema = JSON.parse(
  readFileSync(path.join(__dirname, '../../../docs/src/protocol-schema.json'), 'utf8'),
) as { methods: Record<string, unknown> };

describe('relay', () => {
  it('lets the page read threads and drive a running turn', () => {
    expect(refusal('thread/list', {})).toBeNull();
    expect(refusal('thread/list', undefined)).toBeNull();
    expect(refusal('turn/interrupt', { threadId: 's' })).toBeNull();
    // The Context card: a read.
    expect(refusal('thread/context/read', { threadId: 's' })).toBeNull();
  });

  it('lets the page list the scheduled jobs and take a change back, not make one', () => {
    expect(refusal('job/list', {})).toBeNull();
    // What a project is made of names a folder: the main process checks it.
    expect(refusal('project/list', {})).toBeNull();
    expect(refusal('project/move', { projectId: 'p' })).toBeNull();
    expect(refusal('thread/metadata/update', { threadId: 's', projectId: 'p' })).toBeNull();
    for (const method of ['project/create', 'project/update', 'project/delete']) {
      expect(refusal(method, { projectId: 'p' })).toMatch(/isn't open to the page/);
    }
    expect(refusal('job/undo', { threadId: 's', itemId: 'i' })).toBeNull();
    // A job made from here could run in Auto without anyone having said so.
    expect(refusal('job/create', {})).toMatch(/isn't open to the page/);
    expect(refusal('job/update', { jobId: 'j', prompt: 'x' })).toMatch(/takes jobId and status/);
    expect(refusal('job/update', { jobId: 'j', status: 'finished' })).toMatch(/active or pauses/);
    expect(refusal('job/update', { jobId: 'j', status: 'paused' })).toBeNull();
    expect(refusal('job/run', { jobId: 'j' })).toBeNull();
    // Asked about first, in the main process.
    expect(refusal('job/delete', { jobId: 'j' })).toMatch(/isn't open to the page/);
  });

  it('lets the page archive a thread and bring it back: both are undone by the other', () => {
    expect(refusal('thread/archive', { threadId: 's' })).toBeNull();
    // Discarding a worktree's changes is the main process's to confirm.
    expect(refusal('thread/archive', { threadId: 's', discardWorktreeChanges: true })).not.toBeNull();
    expect(refusal('thread/unarchive', { threadId: 's' })).toBeNull();
    // The `/mcp` dialog's Reconnect and Sign out.
    expect(refusal('config/mcpServer/reload', {})).toBeNull();
    expect(refusal('mcpServer/oauth/logout', { name: 'linear' })).toBeNull();
    // Sign-in goes through the main process, which opens the page itself.
    expect(refusal('mcpServer/oauth/login', { name: 'linear' })).not.toBeNull();
    expect(refusal('thread/delete', { threadId: 's' })).toMatch(/isn't open to the page/);
  });

  it("keeps the server's settings, keys and lifetime away from the page", () => {
    for (const method of [
      'config/batchWrite',
      'config/read',
      'modelProvider/apiKey/set',
      'webSearch/apiKey/set',
      'mcpServer/oauth/login',
      'thread/delete',
      'feedback/save',
      'serve/stop',
      'initialize',
    ]) {
      expect(refusal(method, {}), method).toMatch(/isn't open to the page/);
    }
  });

  it('refuses what later steps add with their checks', () => {
    // Each needs a check of its parameters first (a folder, a mode, a config).
    for (const method of ['thread/start']) {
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

  it("opens a thread by its id alone: its folder and what it runs with are not the page's to choose", () => {
    expect(refusal('thread/resume', { threadId: 's1' })).toBeNull();
    expect(refusal('thread/resume', {})).toMatch(/threadId/);
    expect(refusal('thread/resume', { threadId: 's1', cwd: '/' })).toMatch(/cwd/);
    expect(refusal('thread/resume', { threadId: 's1', config: { mode: 'auto' } })).toMatch(/config/);
    expect(refusal('thread/resume', { threadId: 's1', baseUrl: 'https://x' })).toMatch(/baseUrl/);
  });

  it('searches what was said in threads, by a term, in the list or the archive', () => {
    expect(refusal('thread/search', { searchTerm: 'retry budget' })).toBeNull();
    expect(refusal('thread/search', { searchTerm: 'retry', archived: true, limit: 25, sortKey: 'updated_at' })).toBeNull();
    expect(refusal('thread/search', {})).toMatch(/needs a searchTerm/);
    expect(refusal('thread/search', { searchTerm: 7 })).toMatch(/needs a searchTerm/);
    expect(refusal('thread/search', { searchTerm: 'retry', includeToolOutput: true })).toMatch(/not includeToolOutput/);
    expect(refusal('thread/search', { searchTerm: 'retry', cwd: '/' })).toMatch(/not cwd/);
  });

  it('sends a typed prompt, and nothing that would raise the turn or reach outside the thread', () => {
    const text = [{ type: 'text', text: 'hello' }];
    expect(refusal('turn/start', { threadId: 's', input: text })).toBeNull();
    expect(refusal('turn/steer', { threadId: 's', expectedTurnId: 't', input: text })).toBeNull();
    expect(refusal('turn/start', { threadId: 's', input: text, mode: 'auto' })).toMatch(/mode/);
    expect(refusal('turn/start', { threadId: 's', input: text, outputSchema: {} })).toMatch(/outputSchema/);
    expect(refusal('turn/start', { threadId: 's', input: [] })).toMatch(/input/);
    expect(refusal('turn/start', { threadId: 's', input: [{ type: 'mention', path: '/etc/passwd', name: 'p' }] })).toMatch(
      /only files the app picked/,
    );
    expect(refusal('turn/start', { input: text })).toMatch(/threadId/);
  });

  it('attaches only files the main process handed the page', () => {
    const vouched = new Set(['/w/koda/src/main.rs', '/tmp/koda-app-pasted/pasted-1.png']);
    const attachable = { has: (p: unknown) => typeof p === 'string' && vouched.has(p) };
    const start = (...input: unknown[]) => refusal('turn/start', { threadId: 's', input }, attachable);
    const text = { type: 'text', text: 'look' };
    expect(start(text, { type: 'mention', name: 'main.rs', path: '/w/koda/src/main.rs' })).toBeNull();
    expect(start(text, { type: 'localImage', path: '/tmp/koda-app-pasted/pasted-1.png' })).toBeNull();
    expect(
      refusal('turn/steer', { threadId: 's', expectedTurnId: 't', input: [{ type: 'mention', name: 'm', path: '/w/koda/src/main.rs' }] }, attachable),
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
    // And whether they dictated it, as the prompt box marks it.
    for (const parts of [promptParts('push the kernel'), unseen(promptParts('push the kernel'))]) {
      const [part] = marked(parts, ['push the kernel']);
      expect(part).toMatchObject({ dictated: true });
      expect(start(part)).toBeNull();
    }
    expect(start({ type: 'text', text: 'x', dictated: 'yes' })).toMatch(/a text part is its text/);
    expect(start({ type: 'text', text: 'x', dictated: true, more: true })).toMatch(/a text part is its text/);
    expect(start({ type: 'mention', path: '/w/koda/src/main.rs' })).toMatch(/name and path/);
    expect(start({ type: 'localImage', path: '/tmp/koda-app-pasted/pasted-1.png', detail: 'high' })).toMatch(/path/);
    // With nothing vouched for, as before attachments: text only.
    expect(refusal('turn/start', { threadId: 's', input: [{ type: 'mention', name: 'm', path: '/w/koda/src/main.rs' }] })).toMatch(
      /only files the app/,
    );
  });

  it('refuses what is not a method and params that are not an object', () => {
    expect(refusal(42, {})).not.toBeNull();
    expect(refusal('thread/list', [])).not.toBeNull();
    expect(refusal('thread/list', 'x')).not.toBeNull();
  });

  it("names only methods Koda's protocol has", () => {
    for (const method of RELAYED_METHODS) {
      expect(schema.methods, method).toHaveProperty([method]);
    }
  });
});
