// The card for the first use of dictation (`src/renderer/speechDownload.ts`).
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { DictationModel } from '../src/protocol/types.gen';
import { type DownloadCard, SpeechDownload } from '../src/renderer/speechDownload';
import { SpeechDownloadCard } from '../src/renderer/SpeechDownloadCard';

const totalBytes = 1_082_025_301;

function setUp(model: DictationModel | null = { state: 'missing', downloadedBytes: 0, totalBytes }) {
  let now = model;
  const download = vi.fn(async () => {});
  const cancel = vi.fn(async () => {});
  const store = new SpeechDownload({ model: () => now, download, cancel });
  const is = (next: Partial<DictationModel>) => {
    now = { ...now!, ...next };
    store.changed();
  };
  return { store, is, download, cancel };
}

describe('the first use of dictation', () => {
  it('asks, downloads and says that it is ready, over the box it was asked for', () => {
    const { store, is, download } = setUp();
    expect(store.card('a')).toBeNull();
    expect(store.wanted('a')).toBe(false);
    expect(store.card('a')).toEqual({ is: 'asking', total: totalBytes });
    expect(store.card('b')).toBeNull();
    store.download();
    expect(download).toHaveBeenCalledOnce();
    is({ state: 'downloading', downloadedBytes: 400_000_000 });
    expect(store.card('a')).toEqual({ is: 'downloading', downloaded: 400_000_000, total: totalBytes });
    // Clicked elsewhere meanwhile, it shows there.
    expect(store.wanted('b')).toBe(false);
    expect(store.card('a')).toBeNull();
    is({ state: 'ready' });
    expect(store.card('b')).toEqual({ is: 'ready' });
    expect(store.wanted('b')).toBe(true);
    expect(store.card('b')).toBeNull();
  });

  it('asks again after Not now and after Cancel', () => {
    const { store, is, cancel } = setUp();
    store.wanted('a');
    store.close();
    expect(store.card('a')).toBeNull();
    store.wanted('a');
    is({ state: 'downloading' });
    store.cancel();
    expect(cancel).toHaveBeenCalledOnce();
    is({ state: 'missing' });
    expect(store.card('a')).toBeNull();
    // What the server says of another's opens nothing.
    is({ state: 'downloading' });
    expect(store.card('a')).toBeNull();
    is({ state: 'missing' });
    store.wanted('a');
    expect(store.card('a')).toMatchObject({ is: 'asking' });
  });

  it('says why a download stopped, also when the box it was over is gone', () => {
    const { store, is } = setUp();
    store.wanted('a');
    is({ state: 'downloading' });
    store.onScreen([]);
    store.onScreen(['b', 'c']);
    is({ state: 'missing', error: 'diskSpace' });
    expect(store.card('b')).toEqual({ is: 'stopped', error: 'diskSpace', missing: totalBytes });
    store.onScreen(['c', 'b']);
    expect(store.card('b')).not.toBeNull();
  });

  it('cancels again once a server is back that didn’t hear it', async () => {
    const { store, is, cancel } = setUp();
    cancel.mockRejectedValueOnce(new Error('not connected'));
    store.wanted('a');
    is({ state: 'downloading' });
    store.cancel();
    await vi.waitFor(() => expect(store.card('a')).toBeNull());
    expect(cancel).toHaveBeenCalledTimes(1);
    is({ state: 'downloading' });
    expect(cancel).toHaveBeenCalledTimes(2);
    is({ state: 'missing' });
    is({ state: 'downloading' });
    expect(cancel).toHaveBeenCalledTimes(2);

    // It came back with nothing downloading: a later one is somebody else's.
    cancel.mockRejectedValueOnce(new Error('not connected'));
    store.wanted('a');
    store.cancel();
    await vi.waitFor(() => expect(store.card('a')).toBeNull());
    is({ state: 'missing' });
    is({ state: 'downloading' });
    expect(cancel).toHaveBeenCalledTimes(3);
  });

  it('shows for a click that comes right after Cancel, and for another’s download that goes on', async () => {
    const { store, is } = setUp();
    store.wanted('a');
    is({ state: 'downloading' });
    store.cancel();
    store.wanted('b');
    is({ state: 'missing' });
    expect(store.card('b')).toMatchObject({ is: 'asking' });
    is({ state: 'downloading' });
    store.cancel();
    is({ state: 'downloading' });
    await new Promise((resolve) => setImmediate(resolve));
    is({ state: 'ready' });
    expect(store.card('b')).toEqual({ is: 'ready' });
  });

  it('goes along with a box that gets another name', () => {
    const { store, is } = setUp();
    store.wanted('opening');
    is({ state: 'downloading' });
    store.rename('opening', 'side');
    store.onScreen(['main', 'side']);
    expect(store.card('side')).toMatchObject({ is: 'downloading' });
    is({ state: 'ready' });
    expect(store.card('side')).toEqual({ is: 'ready' });
  });

  it('is the same object until something changes', () => {
    const { store } = setUp();
    store.wanted('a');
    expect(store.card('a')).toBe(store.card('a'));
  });
});

it('says each in its words', () => {
  const { store } = setUp();
  const says = (card: DownloadCard) => renderToStaticMarkup(createElement(SpeechDownloadCard, { card, store, onPressed: () => {} })).replace(/<[^>]*>+/g, '|').split('|').filter(Boolean);
  const total = totalBytes;
  for (const [card, words] of [
    [
      { is: 'asking', total },
      ['Download speech recognition?', '1.1 GB, once. English only. It runs on this Mac, so your voice stays here. It uses about 1.9 GB of memory while you dictate and for a few minutes after.', 'Not now', 'Download'],
    ],
    [{ is: 'downloading', downloaded: 400_000_000, total }, ['Downloading speech recognition', '0.4 of 1.1 GB', 'Cancel']],
    [{ is: 'ready' }, ['Dictation is ready', 'Click the microphone or press ⌘D.', 'Dismiss']],
    [{ is: 'stopped', error: 'connection', missing: total }, ['The download stopped', 'Check your internet connection.', 'Not now', 'Try again']],
    [{ is: 'stopped', error: 'diskSpace', missing: total }, ['The download stopped', 'Koda needs 1.3 GB of free disk space.', 'Not now', 'Try again']],
    [{ is: 'stopped', error: 'damaged', missing: total }, ['The download stopped', 'The file arrived damaged.', 'Not now', 'Try again']],
    [{ is: 'stopped', error: 'storage', missing: total }, ['The download stopped', 'Koda couldn’t save the file.', 'Not now', 'Try again']],
  ] as Array<[DownloadCard, string[]]>) {
    expect(says(card)).toEqual(words);
  }
});
