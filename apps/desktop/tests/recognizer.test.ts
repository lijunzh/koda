// The main process's half of dictation, with a stand-in for Koda's server.
import { describe, expect, it, vi } from 'vitest';
import { Dictation, type DictationDeps, type DictationEvent } from '../src/main/dictation';
import type { DictationResponse } from '../src/protocol/types.gen';

const sound = () => new Int16Array(1600).buffer;
const ready: DictationResponse = { supported: true, model: { state: 'ready', downloadedBytes: 7, totalBytes: 7 } };

/** Dictation at a server that answers `dictation/start` with 'd1', 'd2' and so on, unless `answers` has something else. */
async function atServer(answers: Record<string, (params: Record<string, unknown>) => unknown> = {}, deps: Partial<DictationDeps> = {}) {
  const asked: Array<[string, unknown]> = [];
  const said: DictationEvent[] = [];
  const told: DictationResponse[] = [];
  let begun = 0;
  const dictation = new Dictation({
    request: async (method, params) => {
      asked.push([method.replace('dictation/', ''), params]);
      if (answers[method]) return answers[method](params as Record<string, unknown>);
      if (method === 'dictation/read') return ready;
      return method === 'dictation/start' ? { dictationId: `d${++begun}` } : {};
    },
    send: (event) => said.push(event),
    tell: (state) => told.push(state),
    microphone: async () => 'granted',
    ...deps,
  });
  await dictation.connected();
  asked.length = 0;
  return { dictation, asked, said, told };
}

describe('dictation in the main process', () => {
  it('passes the sound on and the words back', async () => {
    const { dictation, asked, said } = await atServer();
    expect(await dictation.start(1, '/code/weather')).toBe('granted');
    dictation.audio(1, sound());
    dictation.finish(1);
    // Said after the end: not part of it.
    dictation.audio(1, sound());
    const audio = Buffer.alloc(3200).toString('base64');
    expect(asked).toEqual([
      ['start', { cwd: '/code/weather' }],
      ['appendAudio', { dictationId: 'd1', audio }],
      ['finish', { dictationId: 'd1' }],
    ]);
    dictation.hear({ method: 'dictation/updated', params: { dictationId: 'd1', settled: 'Open the', guess: 'file' } });
    // Another's, and one of no dictation.
    dictation.hear({ method: 'dictation/completed', params: { dictationId: 'd9', text: 'Not ours.' } });
    dictation.hear({ method: 'turn/started', params: {} });
    dictation.hear({ method: 'dictation/completed', params: { dictationId: 'd1', text: 'Open the file.' } });
    dictation.hear({ method: 'dictation/completed', params: { dictationId: 'd1', text: 'Twice.' } });
    expect(said).toEqual([
      { id: 1, type: 'partial', settled: 'Open the', guess: 'file' },
      { id: 1, type: 'final', text: 'Open the file.' },
    ]);
  });

  it('downloads the model, and tells the page how that goes', async () => {
    const model = (state: DictationResponse['model']['state'], downloadedBytes: number) => ({ state, downloadedBytes, totalBytes: 7 });
    const updated = (now: DictationResponse['model']) => dictation.hear({ method: 'dictation/model/updated', params: { model: now } });
    const { dictation, asked, told } = await atServer({
      'dictation/read': () => ({ supported: true, model: model('missing', 0) }),
      'dictation/model/download': () => {
        updated(model('downloading', 0));
        // It ended before the answer, which is older than that.
        updated({ ...model('missing', 0), error: 'diskSpace' });
        return { supported: true, model: model('downloading', 0) };
      },
    });
    await dictation.download();
    expect(dictation.now?.model).toMatchObject({ state: 'missing', error: 'diskSpace' });
    updated(model('downloading', 3));
    await dictation.cancelDownload();
    expect(asked.map(([method]) => method)).toEqual(['model/download', 'model/cancel']);
    expect(told.map(({ model: { state, downloadedBytes } }) => [state, downloadedBytes])).toEqual([
      ['missing', 0],
      ['downloading', 0],
      ['missing', 0],
      ['downloading', 3],
    ]);

    const without = await atServer({ 'dictation/read': () => ({ supported: false, model: model('missing', 0) }) });
    await expect(without.dictation.download()).rejects.toThrow(/no dictation/);
    expect(without.asked).toEqual([]);
  });

  it('hears what the server says of a dictation before its number', async () => {
    const { dictation, said } = await atServer({
      'dictation/start': () => {
        dictation.hear({ method: 'dictation/completed', params: { dictationId: 'd8', text: 'Not ours.' } });
        dictation.hear({ method: 'dictation/completed', params: { dictationId: 'd9' } });
        return { dictationId: 'd9' };
      },
    });
    await dictation.start(1, null);
    expect(said).toEqual([{ id: 1, type: 'error' }]);
  });

  it('says nothing more of one that was cancelled, also before the server had begun it', async () => {
    const { dictation, asked, said } = await atServer();
    await dictation.start(1, null);
    dictation.cancel(1);
    dictation.hear({ method: 'dictation/completed', params: { dictationId: 'd1', text: 'Late.' } });
    const second = dictation.start(2, null);
    dictation.cancel(2);
    await second;
    expect(asked).toEqual([
      ['start', {}],
      ['cancel', { dictationId: 'd1' }],
      ['start', {}],
      ['cancel', { dictationId: 'd2' }],
    ]);
    expect(said).toEqual([]);
  });

  it('ends a dictation that the server gives up or whose connection is lost, and refuses one that it does not begin', async () => {
    const { dictation, said } = await atServer();
    await dictation.start(1, null);
    dictation.hear({ method: 'dictation/completed', params: { dictationId: 'd1' } });
    await dictation.start(2, null);
    dictation.lost();
    expect(said).toEqual([
      { id: 1, type: 'error' },
      { id: 2, type: 'error' },
    ]);
    const refused = await atServer({ 'dictation/start': () => Promise.reject(new Error('another dictation is under way')) });
    await expect(refused.dictation.start(1, null)).rejects.toThrow('another dictation is under way');
    // It isn't open, so nothing more is asked about it.
    refused.dictation.audio(1, sound());
    refused.dictation.cancel(1);
    expect(refused.asked.map(([method]) => method)).toEqual(['start']);
  });

  it('does not listen where the system blocks the microphone', async () => {
    const { dictation, asked } = await atServer({}, { microphone: async () => 'blocked' });
    expect(await dictation.start(1, null)).toBe('blocked');
    dictation.audio(1, sound());
    expect(asked.map(([method]) => method)).toEqual(['start', 'cancel']);
  });

  it('takes nothing from the page but sound for a dictation of its own', async () => {
    const { dictation, asked } = await atServer();
    await expect(dictation.start('1', null)).rejects.toThrow('a new number');
    await dictation.start(1, 7);
    await expect(dictation.start(1, null)).rejects.toThrow('a new number');
    for (const [id, pcm] of [[2, sound()], ['1', sound()], [1, 'sound'], [1, new ArrayBuffer(65 * 1024)]]) dictation.audio(id, pcm);
    dictation.finish(1);
    expect(asked).toEqual([
      ['start', {}],
      ['finish', { dictationId: 'd1' }],
    ]);
  });

  it('is offered once the server says that it has it, and tells how the download is', async () => {
    const made = await atServer({ 'dictation/read': () => ({ ...ready, supported: false }) });
    expect(made.dictation.offered).toBe(false);
    await expect(made.dictation.start(1, null)).rejects.toThrow('no dictation');
    const { dictation, told } = await atServer();
    expect(dictation.offered).toBe(true);
    const model = { state: 'downloading' as const, downloadedBytes: 3, totalBytes: 7 };
    dictation.hear({ method: 'dictation/model/updated', params: { model } });
    expect(told).toEqual([ready, { supported: true, model }]);
    expect(dictation.now).toEqual({ supported: true, model });
  });

  it('asks the system and the server at once, so that the model loads meanwhile', async () => {
    let allow!: (access: 'granted') => void;
    const { dictation, asked } = await atServer({}, { microphone: () => new Promise((resolve) => (allow = resolve)) });
    const started = dictation.start(1, null);
    await vi.waitFor(() => expect(asked).toEqual([['start', {}]]));
    allow('granted');
    expect(await started).toBe('granted');
  });
});
