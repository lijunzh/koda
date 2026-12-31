// What a prompt box does with what is said in it (`src/renderer/dictation.ts`).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { MicrophoneAccess } from '../src/main/dictation';
import { added, type DictationBox, type DictationDeps, DictationStore } from '../src/renderer/dictation';
import { chosenOf, type MicrophoneHeard, microphoneProblem, microphones, openMicrophone, plainName } from '../src/renderer/microphone';
import { unseen } from '../src/renderer/comments';

/** A store with a microphone and a recognizer the test plays. */
function setUp(texts: Record<string, string> = {}, deps: Partial<DictationDeps> = {}) {
  const log: string[] = [];
  const dictated: string[] = [];
  const microphones: Array<MicrophoneHeard & { closed: boolean }> = [];
  const store = new DictationStore({
    open: async (heard) => {
      const microphone = { ...heard, closed: false };
      microphones.push(microphone);
      return {
        name: 'Webcam',
        close: async () => {
          microphone.closed = true;
        },
      };
    },
    start: async (id) => {
      log.push(`start ${id}`);
      return 'granted';
    },
    audio: (id) => void log.push(`audio ${id}`),
    finish: async (id) => void log.push(`finish ${id}`),
    cancel: async (id) => void log.push(`cancel ${id}`),
    now: Date.now,
    ...deps,
  });
  const box = (key: string): DictationBox => ({ key, read: (k) => texts[k] ?? '', write: (k, text, said) => {
    texts[k] = text;
    if (said) dictated.push(said);
  } });
  return { store, texts, dictated, log, microphones, box };
}

const tick = () => vi.waitFor(() => Promise.resolve());

describe('dictating', () => {
  it('shows the words as they come, and leaves the final ones in the box', async () => {
    const { store, texts, dictated, log, microphones, box } = setUp({ a: 'Please ' });
    const result = store.start(box('a'));
    expect(store.listening('a')).toEqual({ text: 'Please ', at: [7, 7], settled: '', guess: '', finishing: false });
    await vi.waitFor(() => expect(microphones).toHaveLength(1));
    microphones[0].sound(new ArrayBuffer(2), 0.5);
    expect(store.levels().at(-1)).toBe(0.5);
    store.hear({ id: 1, type: 'partial', settled: 'open the', guess: 'file' });
    expect(store.listening('a')).toMatchObject({ settled: 'open the', guess: 'file' });
    expect(texts.a).toBe('Please ');
    void store.finish('a');
    expect(store.listening('a')?.finishing).toBe(true);
    await vi.waitFor(() => expect(log).toEqual(['start 1', 'audio 1', 'finish 1']));
    expect(microphones[0].closed).toBe(true);
    store.hear({ id: 1, type: 'final', text: 'open the file.' });
    expect(await result).toEqual({ words: 'open the file.', text: 'Please open the file.', cursor: 21, shown: true });
    expect(texts.a).toBe('Please open the file.');
    expect(dictated).toEqual(['open the file.']);
    expect(store.listening('a')).toBeNull();
  });

  it('puts the words where the cursor was, with spaces where words need them', async () => {
    for (const [text, at, said, want, cursor] of [
      ['', [0, 0], ' Hello there. ', 'Hello there.', 12],
      ['fix it', [6, 6], 'now', 'fix it now', 10],
      ['fix it', [0, 0], 'please', 'please fix it', 6],
      ['fix the thing now', [8, 13], 'test', 'fix the test now', 12],
      ['look at ()', [9, 9], 'main', 'look at (main)', 13],
      ['wait, ', [6, 6], '', 'wait, ', 6],
      ['one\n', [4, 4], 'two', 'one\ntwo', 7],
      ['open .env', [5, 5], 'the file', 'open the file .env', 13],
      ['use `foo` here', [4, 4], 'the', 'use the `foo` here', 7],
      ['say "', [5, 5], 'hello', 'say "hello', 10],
      ['it is "so"', [10, 10], 'now', 'it is "so" now', 14],
    ] as Array<[string, [number, number], string, string, number]>) {
      const { store, texts, microphones, box } = setUp({ a: text });
      const result = store.start(box('a'), at);
      await vi.waitFor(() => expect(microphones).toHaveLength(1));
      await tick();
      void store.finish('a');
      store.hear({ id: 1, type: 'final', text: said });
      expect(await result, `${text}|${said}`).toMatchObject({ text: want, cursor });
      expect(texts.a).toBe(want);
    }
  });

  it('puts the words behind a text that changed meanwhile', async () => {
    const { store, texts, microphones, box } = setUp({ a: 'old' });
    const result = store.start(box('a'), [0, 0]);
    await vi.waitFor(() => expect(microphones).toHaveLength(1));
    // A stopped turn gave its queue back.
    texts.a = 'given back\n\nold';
    void store.finish('a');
    await tick();
    store.hear({ id: 1, type: 'final', text: 'new' });
    expect(await result).toMatchObject({ text: 'given back\n\nold new' });
  });

  it('leaves the box as it was when cancelled, also while the last words are coming', async () => {
    for (const ending of [false, true]) {
      const { store, texts, log, microphones, box } = setUp({ a: 'mine' });
      const result = store.start(box('a'));
      await vi.waitFor(() => expect(microphones).toHaveLength(1));
      await tick();
      store.hear({ id: 1, type: 'partial', settled: 'oops', guess: '' });
      if (ending) void store.finish('a');
      store.cancel('a');
      expect(await result).toBeNull();
      expect(microphones[0].closed).toBe(true);
      // Late: it is over.
      store.hear({ id: 1, type: 'final', text: 'oops' });
      await tick();
      expect(texts.a).toBe('mine');
      expect(log.filter((line) => line !== 'start 1')).toEqual(['cancel 1']);
    }
  });

  it('ends the one that listens when another box starts, each with its own words', async () => {
    const { store, texts, microphones, box } = setUp();
    void store.start(box('a'));
    await vi.waitFor(() => expect(microphones).toHaveLength(1));
    await tick();
    void store.start(box('b'));
    expect(store.active).toBe('b');
    expect(store.listening('a')?.finishing).toBe(true);
    await vi.waitFor(() => expect(microphones).toHaveLength(2));
    await tick();
    expect(microphones.map((m) => m.closed)).toEqual([true, false]);
    store.hear({ id: 2, type: 'partial', settled: 'for b', guess: '' });
    store.hear({ id: 1, type: 'final', text: 'for a' });
    void store.finish('b');
    store.hear({ id: 2, type: 'final', text: 'for b' });
    expect(texts).toEqual({ a: 'for a', b: 'for b' });
  });

  it('follows a box that gets another name', async () => {
    const { store, texts, microphones, box } = setUp({ opening: '' });
    void store.start(box('opening'));
    await vi.waitFor(() => expect(microphones).toHaveLength(1));
    await tick();
    store.rename('opening', 'fork');
    expect(store.listening('opening')).toBeNull();
    void store.finish('fork');
    store.hear({ id: 1, type: 'final', text: 'a question' });
    expect(texts).toEqual({ opening: '', fork: 'a question' });
  });

  it('ends with what is typed, which goes behind the words', async () => {
    for (const [said, typed, want] of [
      ['run the tests', ['x', 'y'], 'run the tests xy'],
      ['run the tests', [',', ' ', 'then'], 'run the tests, then'],
      ['', ['x'], 'x'],
    ] as Array<[string, string[], string]>) {
      const { store, texts, microphones, box } = setUp();
      void store.start(box('a'));
      await vi.waitFor(() => expect(microphones).toHaveLength(1));
      await tick();
      for (const key of typed) store.type('a', key);
      store.hear({ id: 1, type: 'final', text: said });
      expect(texts.a).toBe(want);
    }
  });

  it('takes back with Backspace what was typed last, then the end of the words', async () => {
    for (const [keys, want] of [
      [['x', 'y', '⌫', 'z'], 'Mine: say hello. xz'],
      [['⌫'], 'Mine: say hello'],
      [['⌫', '⌫', '!'], 'Mine: say hell!'],
      [['é', '⌫', '👍🏽', '⌫', '?'], 'Mine: say hello.?'],
    ] as Array<[string[], string]>) {
      const { store, texts, microphones, box } = setUp({ a: 'Mine:' });
      void store.start(box('a'));
      await vi.waitFor(() => expect(microphones).toHaveLength(1));
      await tick();
      for (const key of keys) key === '⌫' ? store.erase('a') : store.type('a', key);
      expect(store.listening('a')?.finishing).toBe(true);
      store.hear({ id: 1, type: 'final', text: 'say hello.' });
      expect(texts.a, keys.join('')).toBe(want);
    }
  });

  it('leaves the text around the words as Backspace in a text field would', async () => {
    for (const [text, at, said, want] of [
      ['Say now', [4, 4], 'hello.', 'Say hello now'],
      ['keep this word', [5, 9], '', 'keep  word'],
      ['foobar', [3, 3], '', 'fobar'],
    ] as Array<[string, [number, number], string, string]>) {
      const { store, texts, microphones, box } = setUp({ a: text });
      void store.start(box('a'), at);
      await vi.waitFor(() => expect(microphones).toHaveLength(1));
      await tick();
      store.erase('a');
      store.hear({ id: 1, type: 'final', text: said });
      expect(texts.a).toBe(want);
    }
  });

  it('finds what was typed into a text since, wherever that was', () => {
    for (const [text, now, want] of [
      ['Say hello.', 'Say hello. next', ' next'],
      ['Say hello. Then stop.', 'Say hello. next Then stop.', 'next '],
      ['Say hello.', 'Say hello.', ''],
      ['Say hello.', 'Say hell.', ''],
      ['aa', 'aaa', 'a'],
      ['', 'next', 'next'],
    ]) {
      expect(added(text, now), now).toBe(want);
    }
  });

  it('says whether the final words are those that showed', async () => {
    for (const [shown, final, same] of [
      [['open the', 'file'], 'Open the file.', true],
      [["don't", 'push'], 'Don’t push!', true],
      [["don't", 'push'], 'Do push.', false],
      [['', ''], 'Delete it.', false],
      // A sign that makes an address or picks a skill isn't a sentence's punctuation.
      [['open https', 'example com'], 'Open https://example.com.', false],
      [['use', 'ship'], 'Use $ship.', false],
      [['wait', 'then open a b'], 'Wait: then open a.b', false],
      [['git', 'add'], 'git add .', false],
      [['delete everything', 'in'], 'Delete everything in ..', false],
      [['', ''], '', true],
    ] as Array<[[string, string], string, boolean]>) {
      const { store, microphones, box } = setUp();
      const result = store.start(box('a'));
      await vi.waitFor(() => expect(microphones).toHaveLength(1));
      await tick();
      store.hear({ id: 1, type: 'partial', settled: shown[0], guess: shown[1] });
      void store.finish('a');
      store.hear({ id: 1, type: 'final', text: final });
      expect((await result)?.shown, final).toBe(same);
    }
  });

  it('acts on the text once, however often it is asked, and keeps what is typed after that for later', async () => {
    const { store, texts, microphones, box } = setUp({ a: '' });
    void store.start(box('a'));
    await vi.waitFor(() => expect(microphones).toHaveLength(1));
    await tick();
    const sent: string[] = [];
    const send = ({ text }: { text: string }) => {
      sent.push(text);
      texts.a = '';
    };
    store.type('a', '!');
    store.finishWith('a', send);
    store.finishWith('a', send);
    store.type('a', 'nex');
    store.type('a', 't');
    store.hear({ id: 1, type: 'final', text: 'go' });
    await vi.waitFor(() => expect(texts.a).toBe('next'));
    expect(sent).toEqual(['go!']);
  });

  it('lets a box that goes from the screen keep its words, or drop them unless they were sent', async () => {
    for (const [keep, sending, want] of [
      [true, false, ['', 'go']],
      [false, false, ['', '']],
      [false, true, ['go', 'go']],
    ] as Array<[boolean, boolean, [string, string]]>) {
      const { store, texts, microphones, box } = setUp({ a: '' });
      void store.start(box('a'));
      await vi.waitFor(() => expect(microphones).toHaveLength(1));
      await tick();
      let sent = '';
      if (sending) store.finishWith('a', ({ text }) => void (sent = text));
      store.leave('a', keep);
      store.hear({ id: 1, type: 'final', text: 'go' });
      await tick();
      expect([sent, texts.a]).toEqual(want);
    }
  });

  it('counts only the box that listens as active, not one whose last words are coming', async () => {
    const { store, microphones, box } = setUp();
    void store.start(box('a'));
    await vi.waitFor(() => expect(microphones).toHaveLength(1));
    expect(store.active).toBe('a');
    void store.finish('a');
    expect(store.active).toBeNull();
    expect(store.listening('a')).not.toBeNull();
  });

  it('says that nothing was heard, until the box is typed in or another begins', async () => {
    const { store, texts, microphones, box } = setUp({ a: 'mine' });
    void store.start(box('a'));
    await vi.waitFor(() => expect(microphones).toHaveLength(1));
    await tick();
    void store.finish('a');
    store.hear({ id: 1, type: 'final', text: ' ' });
    expect(store.problem('a')).toBe('nothingHeard');
    expect(texts.a).toBe('mine');
    store.read('a');
    expect(store.problem('a')).toBeNull();
    // Ended by typing, nothing is amiss.
    void store.start(box('a'));
    await vi.waitFor(() => expect(microphones).toHaveLength(2));
    await tick();
    store.type('a', '!');
    store.hear({ id: 2, type: 'final', text: '' });
    expect(store.problem('a')).toBeNull();
    expect(texts.a).toBe('mine!');
  });

  it('sends nothing when the recognizer fails after Enter: the words so far stay, with what was typed since', async () => {
    const { store, texts, microphones, box } = setUp();
    void store.start(box('a'));
    await vi.waitFor(() => expect(microphones).toHaveLength(1));
    await tick();
    store.hear({ id: 1, type: 'partial', settled: 'delete the', guess: 'old' });
    const send = vi.fn();
    store.finishWith('a', send);
    store.type('a', 'next');
    store.hear({ id: 1, type: 'error' });
    await vi.waitFor(() => expect(texts.a).toBe('delete the old next'));
    expect(send).not.toHaveBeenCalled();
    expect(store.problem('a')).toBe('failed');
  });

  it('keeps the words that showed when the recognizer gives up or the microphone goes', async () => {
    const { store, texts, microphones, box } = setUp();
    void store.start(box('a'));
    await vi.waitFor(() => expect(microphones).toHaveLength(1));
    await tick();
    store.hear({ id: 1, type: 'partial', settled: 'so', guess: 'far' });
    microphones[0].lost();
    expect(store.listening('a')?.finishing).toBe(true);
    store.hear({ id: 1, type: 'error' });
    expect(texts.a).toBe('so far');
    expect(store.problem('a')).toBe('failed');
  });

  it('says nothing of silence when the box had something to send', async () => {
    const { store, microphones, box } = setUp({ a: 'mine' });
    void store.start(box('a'));
    await vi.waitFor(() => expect(microphones).toHaveLength(1));
    await tick();
    const send = vi.fn();
    store.finishWith('a', send);
    store.hear({ id: 1, type: 'final', text: '' });
    await vi.waitFor(() => expect(send).toHaveBeenCalledOnce());
    expect(store.problem('a')).toBeNull();
  });

  it('says why the microphone gave no sound, until the next try', async () => {
    const named = (name: string) => Object.assign(new Error(name), { name });
    const cases: Array<[Partial<DictationDeps>, string]> = [
      [{ start: async (): Promise<MicrophoneAccess> => 'blocked' }, 'blocked'],
      [{ open: () => Promise.reject(named('NotAllowedError')) }, 'blocked'],
      [{ open: () => Promise.reject(named('NotFoundError')) }, 'missing'],
      [{ open: () => Promise.reject(named('AbortError')) }, 'failed'],
    ];
    for (const [deps, problem] of cases) {
      const { store, texts, box } = setUp({ a: 'mine' }, deps);
      expect(await store.start(box('a'))).toBeNull();
      expect(store.problem('a')).toBe(problem);
      expect(store.listening('a')).toBeNull();
      expect(texts.a).toBe('mine');
      void store.start(box('a'));
      expect(store.problem('a')).toBeNull();
    }
    expect(microphoneProblem(null)).toBeNull();
  });

  it('closes a microphone that opens after its dictation was over', async () => {
    let opened!: () => void;
    const closed = vi.fn(async () => {});
    const { store, box } = setUp({}, { open: () => new Promise((resolve) => (opened = () => resolve({ name: 'Webcam', close: closed }))) });
    void store.start(box('a'));
    await vi.waitFor(() => expect(opened).toBeDefined());
    store.cancel('a');
    opened();
    await vi.waitFor(() => expect(closed).toHaveBeenCalledTimes(1));
  });
});

describe('a dictation nobody ends', () => {
  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());

  it('ends after a minute without a word, or ten in all, with its words kept', async () => {
    const { store, box } = setUp();
    void store.start(box('a'));
    await vi.advanceTimersByTimeAsync(50_000);
    store.hear({ id: 1, type: 'partial', settled: 'one', guess: '' });
    // The same words again are no new ones.
    await vi.advanceTimersByTimeAsync(30_000);
    store.hear({ id: 1, type: 'partial', settled: 'One.', guess: '' });
    expect(store.listening('a')?.finishing).toBe(false);
    await vi.advanceTimersByTimeAsync(31_000);
    expect(store.listening('a')).toMatchObject({ settled: 'One.', finishing: true });
    store.hear({ id: 1, type: 'final', text: 'One.' });
    expect(store.problem('a')).toBe('silence');

    void store.start(box('b'));
    for (let i = 0; i < 19; i++) {
      await vi.advanceTimersByTimeAsync(30_000);
      store.hear({ id: 2, type: 'partial', settled: `word ${i}`, guess: '' });
    }
    expect(store.listening('b')?.finishing).toBe(false);
    await vi.advanceTimersByTimeAsync(31_000);
    expect(store.listening('b')?.finishing).toBe(true);
    expect(store.problem('b')).toBe('limit');
    // Esc takes that back too.
    store.cancel('b');
    expect(store.problem('b')).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });
});

it('turns the microphone off when its sound cannot be read', async () => {
  const stopped = vi.fn();
  const closed = vi.fn(async () => {});
  vi.stubGlobal('navigator', { mediaDevices: { enumerateDevices: async () => [{ kind: 'audioinput', deviceId: 'w', label: 'Webcam' }], getUserMedia: async () => ({ getTracks: () => [{ stop: stopped, addEventListener: () => {} }], getAudioTracks: () => [] }) } });
  vi.stubGlobal('AudioContext', class {
    audioWorklet = { addModule: () => Promise.reject(new Error('no worklet')) };
    close = closed;
  });
  try {
    await expect(openMicrophone({ sound: () => {}, lost: () => {} })).rejects.toThrow('no worklet');
  } finally {
    vi.unstubAllGlobals();
  }
  expect(stopped).toHaveBeenCalledTimes(1);
  expect(closed).toHaveBeenCalledTimes(1);
});

/** The page's microphones as Chromium lists them, and what opening one was asked with. */
function devices(...list: Array<[deviceId: string, label: string, groupId?: string]>) {
  const asked: Array<string | undefined> = [];
  let gone: string | undefined;
  let named: typeof list | undefined;
  vi.stubGlobal('navigator', {
    mediaDevices: {
      enumerateDevices: async () => [...list.map(([deviceId, label, groupId = deviceId]) => ({ kind: 'audioinput', deviceId, label, groupId })), { kind: 'audiooutput', deviceId: 'x', label: 'Speakers', groupId: 'x' }],
      getUserMedia: async ({ audio }: { audio: { deviceId?: { exact: string } } }) => {
        const id = audio.deviceId?.exact;
        asked.push(id);
        list = named ?? list;
        if (id && id === gone) throw Object.assign(new Error(), { name: 'OverconstrainedError' });
        const track = { stop: () => {}, addEventListener: () => {}, label: 'Default' };
        return { getTracks: () => [track], getAudioTracks: () => [track] };
      },
    },
  });
  vi.stubGlobal(
    'AudioContext',
    class {
      audioWorklet = { addModule: async () => {} };
      createMediaStreamSource = () => ({ connect: () => {} });
    },
  );
  vi.stubGlobal(
    'AudioWorkletNode',
    class {
      port = {};
    },
  );
  return { asked, unplug: (id: string) => void (gone = id), name: (...then: typeof list) => void (named = then) };
}

describe('which microphone', () => {
  const heard = { sound: () => {}, lost: () => {} };
  const webcam = { id: 'w', name: 'Webcam' };
  const headset = { id: 'h', name: 'Headset' };
  afterEach(() => void vi.unstubAllGlobals());

  it('is named without what Chromium adds', () => {
    for (const [label, name] of [
      ['Webcam (046d:0825)', 'Webcam'],
      ['MacBook Pro Microphone (Built-in)', 'MacBook Pro Microphone'],
      ['Desk Mic (Virtual)', 'Desk Mic'],
      ['Studio Mic (left)', 'Studio Mic (left)'],
    ]) {
      expect(plainName(label)).toBe(name);
    }
  });

  it('lists each once, and says which one is the system’s', async () => {
    devices(['default', 'Default - Webcam (046d:0825)', 'g'], ['h', 'Headset'], ['w', 'Webcam (046d:0825)', 'g']);
    expect(await microphones()).toEqual({ system: 'Webcam', named: [headset, webcam] });
    // Before the user has allowed it they have no names.
    devices(['', '']);
    expect(await microphones()).toEqual({ system: null, named: [] });
    expect(chosenOf([webcam], { id: 'an older id', name: 'Webcam' })).toBe(webcam);
    expect(chosenOf([webcam], headset)).toBeUndefined();
  });

  it('is the chosen one, or the system’s with word that the chosen one is missing', async () => {
    const { asked, unplug } = devices(['default', 'Default - Webcam', 'g'], ['h', 'Headset'], ['w', 'Webcam', 'g']);
    expect(await openMicrophone(heard)).toMatchObject({ name: 'Webcam' });
    expect(await openMicrophone(heard, headset)).toMatchObject({ name: 'Headset' });
    expect(await openMicrophone(heard, { id: 'z', name: 'iPhone Microphone' })).toMatchObject({ name: 'Webcam', missing: 'iPhone Microphone' });
    expect(asked).toEqual([undefined, 'h', undefined]);
    // Listed, and gone as it is opened.
    unplug('h');
    expect(await openMicrophone(heard, headset)).toMatchObject({ name: 'Webcam', missing: 'Headset' });
    expect(asked.slice(3)).toEqual(['h', undefined]);
  });

  it('has its name also when the page may only know it once one was open', async () => {
    const { asked, name } = devices(['default', ''], ['h', '']);
    name(['default', 'Default - Webcam', 'g'], ['h', 'Headset'], ['w', 'Webcam', 'g']);
    expect(await openMicrophone(heard, headset)).toEqual({ name: 'Headset', close: expect.any(Function) });
    expect(asked).toEqual([undefined, 'h']);
  });

  it('is shown while it listens', async () => {
    const { store, box } = setUp({}, { open: async () => ({ name: 'Webcam', missing: 'Headset', close: async () => {} }) });
    void store.start(box('a'));
    await vi.waitFor(() => expect(store.listening('a')?.microphone).toEqual({ name: 'Webcam', missing: 'Headset' }));
  });
});

it('leaves the mark for typed text off words nobody saw, and the other parts as they are', () => {
  expect(unseen([{ type: 'text', text: 'see https://example.com', typed: true }, { type: 'localImage', path: '/a.png' }])).toEqual([
    { type: 'text', text: 'see https://example.com' },
    { type: 'localImage', path: '/a.png' },
  ]);
});
