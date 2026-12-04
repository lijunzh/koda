// A finished review's text (the server's `render_review_output_text`, in
// Codex's words) as the Code review card's verdict and findings.
import { describe, expect, it } from 'vitest';
import { byFile, fixMessage, loadDismissed, parseReview, saveDismissed, shownPath } from '../src/renderer/codeReview';
import { findingLine } from '../src/renderer/ReviewPanel';
import { parseDiff } from '../src/renderer/diffs';

const TEXT = `The patch breaks the loop.

Full review comments:

- [P1] Off by one — /repo/src/a.ts:10-12
  The loop skips the last item.
  It needs <=.

- [P2] Unclear name — /repo/src/b.ts:3-3
  Rename it.

- [P3] Another in a.ts — /repo/src/a.ts:30-30
  Also here.`;

describe('parseReview', () => {
  it('reads the verdict and each finding with its file, lines and body', () => {
    const review = parseReview(TEXT);
    expect(review.explanation).toBe('The patch breaks the loop.');
    expect(review.findings).toEqual([
      { index: 0, title: '[P1] Off by one', body: 'The loop skips the last item.\nIt needs <=.', path: '/repo/src/a.ts', start: 10, end: 12 },
      { index: 1, title: '[P2] Unclear name', body: 'Rename it.', path: '/repo/src/b.ts', start: 3, end: 3 },
      { index: 2, title: '[P3] Another in a.ts', body: 'Also here.', path: '/repo/src/a.ts', start: 30, end: 30 },
    ]);
  });

  it('reads one finding, one without a place, and a review with none', () => {
    const one = parseReview('Fine mostly.\n\nReview comment:\n\n- [P2] Something general\n  Look at it.');
    expect(one.findings).toEqual([{ index: 0, title: '[P2] Something general', body: 'Look at it.', path: null, start: null, end: null }]);
    expect(parseReview('Looks good.')).toEqual({ explanation: 'Looks good.', findings: [] });
    expect(parseReview('Reviewer failed to output a response.').findings).toEqual([]);
  });

  it('groups findings by file, in the order given, and shows paths inside the folder relative to it', () => {
    const groups = byFile(parseReview(TEXT).findings);
    expect(groups.map((g) => [g.path, g.findings.map((f) => f.index)])).toEqual([
      ['/repo/src/a.ts', [0, 2]],
      ['/repo/src/b.ts', [1]],
    ]);
    expect(shownPath('/repo/src/a.ts', '/repo')).toBe('src/a.ts');
    expect(shownPath('/repo/src/a.ts', '/repo/')).toBe('src/a.ts');
    expect(shownPath('/elsewhere/a.ts', '/repo')).toBe('/elsewhere/a.ts');
  });

  it('asks Koda to fix one finding, or those still open', () => {
    const [first, second] = parseReview(TEXT).findings;
    expect(fixMessage([first], '/repo')).toBe(
      'Fix this finding from the code review:\n\n- [P1] Off by one — src/a.ts:10-12\n  The loop skips the last item.\n  It needs <=.',
    );
    expect(fixMessage([first, second], '/repo')).toMatch(/^Fix these findings from the code review:\n\n- \[P1\][^]*\n\n- \[P2\] Unclear name — src\/b.ts:3-3\n  Rename it.$/);
  });

  it('keeps the findings dismissed, by review', () => {
    const store = new Map<string, string>();
    const storage = { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v) };
    expect(loadDismissed(storage, 'r1')).toEqual([]);
    saveDismissed(storage, 'r1', [0, 2]);
    expect(loadDismissed(storage, 'r1')).toEqual([0, 2]);
    expect(loadDismissed(storage, 'r2')).toEqual([]);
    store.set('koda.review.dismissed.r3', 'not json');
    expect(loadDismissed(storage, 'r3')).toEqual([]);
  });
});

describe('findingLine', () => {
  const [file] = parseDiff(
    ['diff --git a/src/a.ts b/src/a.ts', '--- a/src/a.ts', '+++ b/src/a.ts', '@@ -9,3 +9,4 @@', ' a', '+b', ' c', '+d'].join('\n'),
  );

  it('puts a finding after the last line of its range the diff shows, else at the top of the file', () => {
    const [p1, , p3] = parseReview(TEXT).findings;
    // Lines 9–12 are shown; 10–12 ends at the last of them.
    expect(findingLine(file, p1)).toBe(file.lines.findIndex((l) => l.newLine === 12));
    expect(findingLine(file, p3)).toBe(-1);
  });
});
