// The Context card's rows: Claude Code's categories in its order, shares of
// the window, and a deferred row only when something is deferred.
import { describe, expect, it } from 'vitest';
import type { ContextBreakdown } from '../src/protocol/types.gen';
import { contextRows, shownPath, tokenCount, updatedAgo, usedPercent } from '../src/renderer/context';

const breakdown = (deferred: number, since = 9_561): ContextBreakdown => ({
  contextWindow: 1_000_000,
  used: 113_900,
  categories: {
    messages: 36_600,
    systemTools: 24_900,
    mcpTools: 18_500,
    systemPrompt: 12_200,
    skills: 7_500,
    memoryFiles: 4_600,
    mcpServerInstructions: 39,
    sinceLastUpdate: since,
    autocompactBuffer: 33_000,
    freeSpace: 853_100,
    mcpToolsDeferred: deferred,
  },
  mcpTools: [],
  memoryFiles: [],
});

describe('context card', () => {
  it('counts tokens as Claude Code does', () => {
    expect([950, 9_561, 33_000, 113_900, 853_100, 1_000_000, 1_250_000].map(tokenCount)).toEqual([
      '950',
      '9.6K',
      '33K',
      '113.9K',
      '853.1K',
      '1M',
      '1.3M',
    ]);
  });

  it('lists the categories in order with their share of the window', () => {
    const rows = contextRows(breakdown(0));
    expect(rows.map((r) => r.label)).toEqual([
      'Messages',
      'System tools',
      'MCP tools',
      'System prompt',
      'Skills',
      'Memory files',
      'MCP server instructions',
      'Since last update',
      'Autocompact buffer',
      'Free space',
    ]);
    expect(rows[0].share).toBe('3.7%');
    expect(rows[6].share).toBe('0.0%');
    expect(rows.filter((r) => r.inWindow).length).toBe(8);
    expect(usedPercent(breakdown(0))).toBe(11);
  });

  it('leaves out Since last update when no reply came after the measure', () => {
    const labels = contextRows(breakdown(0, 0)).map((r) => r.label);
    expect(labels).not.toContain('Since last update');
    expect(labels).toHaveLength(9);
  });

  it('adds a greyed deferred row, outside the window, only when tools are deferred', () => {
    const rows = contextRows(breakdown(196_900));
    const deferred = rows[rows.length - 1];
    expect(deferred).toMatchObject({ label: 'MCP tools (deferred)', share: '—', inWindow: false, deferred: true });
  });

  it('shows a memory file in the session folder from there, any other by its folder and name', () => {
    expect(shownPath('/p/koda/AGENTS.md', '/p/koda')).toBe('AGENTS.md');
    expect(shownPath('/home/me/.config/koda/AGENTS.md', '/p/koda')).toBe('…/koda/AGENTS.md');
    expect(shownPath('/p/kodax/AGENTS.md', '/p/koda')).toBe('…/kodax/AGENTS.md');
    expect(shownPath('/AGENTS.md', null)).toBe('/AGENTS.md');
  });

  it('says how long ago the card was read', () => {
    expect([0, 59_000, 60_000, 45 * 60_000, 60 * 60_000, 3 * 3600_000].map(updatedAgo)).toEqual([
      'just now',
      'just now',
      '1 min ago',
      '45 min ago',
      '1 hour ago',
      '3 hours ago',
    ]);
  });
});
