// The main process's half of dictation, with a stand-in for the recognizer.
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Dictation, type DictationDeps, dictationEvent } from '../src/main/dictation';
import { dictationWords } from '../src/main/dictation-words';
import { scratch } from './helpers';

const program = path.join(__dirname, 'fake-recognizer.mjs');
const sound = () => new Int16Array(1600).buffer;
let made: Dictation | undefined;
afterEach(() => made?.stop());

function recognizer(script: object[], deps: Partial<DictationDeps> = {}) {
  const heardIn = path.join(scratch(), 'heard');
  const said: object[] = [];
  const dictation = new Dictation({
    program,
    env: { ...process.env, FAKE_DICTATION: JSON.stringify(script), FAKE_DICTATION_HEARD: heardIn },
    send: (event) => said.push(event),
    microphone: async () => 'granted',
    ...deps,
  });
  made = dictation;
  const heard = (): Array<{ id: number; type: string; bytes?: number }> =>
    existsSync(heardIn) ? readFileSync(heardIn, 'utf8').trim().split('\n').map((line) => JSON.parse(line)) : [];
  return { dictation, said, heard };
}
const soon = { timeout: 30_000 };

describe('dictation in the main process', () => {
  it('passes the sound on and the words back, and keeps the recognizer for the next one', async () => {
    const { dictation, said, heard } = recognizer([{ partials: [['Open the', 'file']], final: 'Open the file.' }, { final: 'Again.' }]);
    expect(await dictation.start(1)).toBe('granted');
    dictation.audio(1, sound());
    dictation.finish(1);
    // Said after the end: not part of it.
    dictation.audio(1, sound());
    await vi.waitFor(() => expect(said).toHaveLength(2), soon);
    expect(said).toEqual([
      { id: 1, type: 'partial', settled: 'Open the', guess: 'file' },
      { id: 1, type: 'final', text: 'Open the file.' },
    ]);
    await dictation.start(2);
    dictation.finish(2);
    // The second entry of its script: the same program still runs.
    await vi.waitFor(() => expect(said.at(-1)).toEqual({ id: 2, type: 'final', text: 'Again.' }), soon);
    expect(heard().map((h) => [h.id, h.type, h.bytes])).toEqual([
      [1, 'start', undefined],
      [1, 'audio', 3200],
      [1, 'finish', undefined],
      [2, 'start', undefined],
      [2, 'finish', undefined],
    ]);
  });

  it('says nothing more of one that was cancelled', async () => {
    const hold = path.join(scratch(), 'go');
    const { dictation, said } = recognizer([{ final: 'Late.', hold }, { final: 'Next.' }]);
    await dictation.start(1);
    dictation.finish(1);
    dictation.cancel(1);
    writeFileSync(hold, '');
    await dictation.start(2);
    dictation.finish(2);
    await vi.waitFor(() => expect(said).toEqual([{ id: 2, type: 'final', text: 'Next.' }]), soon);
  });

  it('ends a dictation whose recognizer stops, cannot start or takes too long, and starts another for the next', async () => {
    const stops = recognizer([{ exit: true }]);
    await stops.dictation.start(1);
    stops.dictation.audio(1, sound());
    await vi.waitFor(() => expect(stops.said).toEqual([{ id: 1, type: 'error' }]), soon);
    await stops.dictation.start(2);
    stops.dictation.audio(2, sound());
    await vi.waitFor(() => expect(stops.said.at(-1)).toEqual({ id: 2, type: 'error' }), soon);
    stops.dictation.stop();

    const missing = recognizer([], { program: path.join(scratch(), 'none') });
    await missing.dictation.start(1);
    await vi.waitFor(() => expect(missing.said).toEqual([{ id: 1, type: 'error' }]), soon);

    const slow = recognizer([{ final: 'Never.', hold: path.join(scratch(), 'never') }], { finalWithinMs: 50 });
    await slow.dictation.start(1);
    slow.dictation.finish(1);
    await vi.waitFor(() => expect(slow.said).toEqual([{ id: 1, type: 'error' }]), soon);
  });

  it('does not listen where the system blocks the microphone', async () => {
    const { dictation, heard } = recognizer([{ final: 'x' }], { microphone: async () => 'blocked' });
    expect(await dictation.start(1)).toBe('blocked');
    dictation.audio(1, sound());
    await vi.waitFor(() => expect(heard().map((h) => h.type)).toEqual(['start', 'cancel']), soon);
  });

  it('takes nothing from the page but sound for a dictation of its own', async () => {
    const { dictation, heard } = recognizer([{ final: 'x' }]);
    await expect(dictation.start('1')).rejects.toThrow('a new number');
    await dictation.start(1);
    await expect(dictation.start(1)).rejects.toThrow('a new number');
    for (const [id, pcm] of [[2, sound()], ['1', sound()], [1, 'sound'], [1, new ArrayBuffer(65 * 1024)]]) dictation.audio(id, pcm);
    dictation.finish(1);
    await vi.waitFor(() => expect(heard().map((h) => h.type)).toEqual(['start', 'finish']), soon);
    const none = recognizer([], { program: null }).dictation;
    expect(none.available).toBe(false);
    await expect(none.start(1)).rejects.toThrow('there is no recognizer');
  });
});

it('hints the names the page gives, ahead of the general words, and nothing that is no name', () => {
  const words = dictationWords(['weather-app', ' feat/week\nview ', '', 7, 'x'.repeat(81), 'weather-app', 'Koda']);
  expect(words.slice(0, 3)).toEqual(['weather-app', 'feat/week view', 'Koda']);
  expect(words.filter((word) => word === 'Koda')).toHaveLength(1);
  expect(words).toContain('worktree');
  expect(dictationWords('weather-app')).toEqual(dictationWords(undefined));
  expect(dictationWords(Array.from({ length: 20 }, (_, i) => `name-${i}`)).filter((word) => word.startsWith('name-'))).toHaveLength(8);
});

it('reads only the lines a recognizer has', () => {
  for (const [line, event] of [
    ['{"id":1,"type":"partial","settled":"a","guess":"b","more":1}', { id: 1, type: 'partial', settled: 'a', guess: 'b' }],
    ['{"id":1,"type":"final","text":"a"}', { id: 1, type: 'final', text: 'a' }],
    ['{"id":1,"type":"error","message":"private"}', { id: 1, type: 'error' }],
    ['{"id":1,"type":"final"}', null],
    ['{"id":"1","type":"error"}', null],
    ['{"type":"error"}', null],
    ['null', null],
    ['loading the model', null],
    ['', null],
  ] as const) {
    expect(dictationEvent(line), line).toEqual(event);
  }
});
