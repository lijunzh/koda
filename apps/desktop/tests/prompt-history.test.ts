import { describe, expect, it } from 'vitest';
import { NO_RECALL, onFirstLine, onLastLine, recallDown, recallUp, searchHistory } from '../src/renderer/promptHistory';
import { appendHistory, readHistory } from '../src/main/history';
import { mkdtempSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const entries = ['fix the build', 'run the tests', 'run the tests', 'commit it'];

describe('the prompt history, as Claude Code recalls it', () => {
  it('steps back with ↑ from the newest, and forward with ↓ to what was typed', () => {
    const one = recallUp(entries, NO_RECALL, 'half typed');
    expect(one?.text).toBe('commit it');
    // A repeat of the entry before it is stepped over.
    const two = recallUp(entries, one!.recall, '');
    expect(two?.text).toBe('run the tests');
    const three = recallUp(entries, two!.recall, '');
    expect(three?.text).toBe('fix the build');
    expect(recallUp(entries, three!.recall, '')).toBeNull();
    const back = recallDown(entries, three!.recall);
    expect(back?.text).toBe('run the tests');
    const end = recallDown(entries, recallDown(entries, back!.recall)!.recall);
    expect(end).toEqual({ recall: NO_RECALL, text: 'half typed' });
    expect(recallDown(entries, NO_RECALL)).toBeNull();
    expect(recallUp([], NO_RECALL, '')).toBeNull();
  });

  it('knows the first and last line', () => {
    expect(onFirstLine('a\nb', 1)).toBe(true);
    expect(onFirstLine('a\nb', 2)).toBe(false);
    expect(onLastLine('a\nb', 2)).toBe(true);
    expect(onLastLine('a\nb', 0)).toBe(false);
  });

  it('searches newest first, case aside, each prompt once', () => {
    expect(searchHistory(entries, 'RUN')).toEqual(['run the tests']);
    expect(searchHistory(entries, '')).toEqual(['commit it', 'run the tests', 'fix the build']);
    expect(searchHistory(entries, 'nothing')).toEqual([]);
  });
});

describe("the history file, the TUI's and Codex's record", () => {
  it("appends a line in Codex's shape and reads the texts back, oldest first", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), 'koda-history-'));
    const file = path.join(dir, 'history.jsonl');
    expect(await readHistory(file)).toEqual([]);
    writeFileSync(file, '{"session_id":"tui","ts":1,"text":"from the TUI"}\nnot json\n', { mode: 0o600 });
    await appendHistory(file, { sessionId: 's1', text: 'from the app' }, () => 2_000);
    await appendHistory(file, { sessionId: 's1', text: '   ' });
    expect(await readHistory(file)).toEqual(['from the TUI', 'from the app']);
    expect(readFileSync(file, 'utf8').split('\n')[2]).toBe('{"session_id":"s1","ts":2,"text":"from the app"}');
    expect(statSync(file).mode & 0o777).toBe(0o600);
  });
});
