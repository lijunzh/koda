import { describe, expect, it } from 'vitest';
import { lastCompactedAt, untilAutoCompact, updatedAgo } from '../src/renderer/context';

describe("the Context card's compaction lines, as Claude Code's", () => {
  it('counts what is left before the automatic compaction', () => {
    const context = { contextWindow: 1_000_000, used: 480_000, categories: { autocompactBuffer: 150_000 } as never };
    expect(untilAutoCompact(context, null, null)).toBe(370_000);
    expect(untilAutoCompact({ ...context, used: 900_000 }, null, null)).toBe(0);
    // Before the breakdown: 85% of the window, less the tokens counted.
    expect(untilAutoCompact(null, 50_000, 200_000)).toBe(120_000);
    expect(untilAutoCompact(null, null, 200_000)).toBeNull();
  });

  it('finds the last compaction, at its end, else its start, else its turn', () => {
    expect(lastCompactedAt([{ startedAt: 10, items: [{ type: 'agentMessage' }] }])).toBeNull();
    expect(
      lastCompactedAt([
        { startedAt: 10, items: [{ type: 'contextCompaction', completedAtMs: 11_000 }] },
        { startedAt: 20, items: [{ type: 'contextCompaction', startedAtMs: 21_000 }, { type: 'agentMessage' }] },
      ]),
    ).toBe(21_000);
    expect(lastCompactedAt([{ startedAt: 30, items: [{ type: 'contextCompaction' }] }])).toBe(30_000);
  });

  it('says how long ago in minutes, hours or days', () => {
    expect(updatedAgo(30_000)).toBe('just now');
    expect(updatedAgo(4 * 3_600_000)).toBe('4 hours ago');
    expect(updatedAgo(3 * 86_400_000)).toBe('3 days ago');
  });
});
