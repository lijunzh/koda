import { describe, expect, it } from 'vitest';
import { type AutoReviewDeps, readAutoReview, setAutoReview } from '../src/main/auto-review';

describe('who answers in Auto', () => {
  const server = (config: Record<string, unknown>, yes = true) => {
    const sent: Array<[string, unknown]> = [];
    const deps = {
      request: async (method: string, params: unknown) => {
        sent.push([method, params]);
        return method === 'config/read' ? { config } : {};
      },
      confirmOn: async () => yes,
    } as unknown as AutoReviewDeps;
    return { sent, deps };
  };

  it('is the second model unless the config says the user', async () => {
    expect(await readAutoReview(server({}).deps)).toBe(true);
    expect(await readAutoReview(server({ approvals_reviewer: 'auto_review' }).deps)).toBe(true);
    expect(await readAutoReview(server({ approvals_reviewer: 'user' }).deps)).toBe(false);
  });

  it('is written to the config, and only as on or off', async () => {
    const { sent, deps } = server({});
    expect(await setAutoReview(deps, false)).toBe(false);
    expect(sent).toEqual([
      ['config/batchWrite', { edits: [{ keyPath: 'approvals_reviewer', value: 'user', mergeStrategy: 'replace' }] }],
    ]);
    await expect(setAutoReview(deps, 'no')).rejects.toThrow('refused');
    expect(sent).toHaveLength(1);
  });

  it('turns on only after a yes in the dialog', async () => {
    const declined = server({ approvals_reviewer: 'user' }, false);
    expect(await setAutoReview(declined.deps, true)).toBe(false);
    expect(declined.sent.map(([method]) => method)).toEqual(['config/read']);
    const accepted = server({ approvals_reviewer: 'user' });
    expect(await setAutoReview(accepted.deps, true)).toBe(true);
    expect(accepted.sent.map(([method]) => method)).toEqual(['config/batchWrite']);
  });
});
