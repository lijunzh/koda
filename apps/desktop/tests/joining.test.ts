// Joining a thread that Koda is opening by itself: tried again while the
// server says so, and no other refusal is.
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { afterEach, expect, it, vi } from 'vitest';
import { join, REOPENING } from '../src/renderer/joining';

const refusal = `${REOPENING} which an update cut off. Try again in a moment.`;
const answers: Array<Error | { thread: { id: string } }> = [];
const request = vi.fn(async () => {
  const answer = answers.length > 1 ? answers.shift()! : answers[0];
  if (answer instanceof Error) throw answer;
  return answer;
});
vi.stubGlobal('window', { koda: { request } });

afterEach(() => {
  vi.useRealTimers();
  request.mockClear();
  answers.length = 0;
});

it('goes by the words of the server', () => {
  const protocol = readFileSync(path.join(__dirname, '../../../koda-protocol/src/thread.rs'), 'utf8');
  expect(protocol).toContain(`pub const REOPENING: &str = "${REOPENING}"`);
});

it('tries again until the thread is open', async () => {
  vi.useFakeTimers();
  answers.push(new Error(refusal), new Error(refusal), { thread: { id: 'a' } });
  const joined = join('a', () => true);
  await vi.advanceTimersByTimeAsync(10_000);
  expect((await joined).id).toBe('a');
  expect(request).toHaveBeenCalledTimes(3);
});

it('gives up after two minutes, or once nobody waits, and at once for another reason', async () => {
  vi.useFakeTimers();
  answers.push(new Error(refusal));
  const long = join('a', () => true).catch((e: Error) => e.message);
  await vi.advanceTimersByTimeAsync(130_000);
  expect(await long).toBe(refusal);

  request.mockClear();
  const left = join('a', () => false).catch((e: Error) => e.message);
  await vi.advanceTimersByTimeAsync(10_000);
  expect(await left).toBe(refusal);
  expect(request).toHaveBeenCalledTimes(1);

  answers[0] = new Error('no such thread');
  await expect(join('a', () => true)).rejects.toThrow('no such thread');
  expect(request).toHaveBeenCalledTimes(2);
});
