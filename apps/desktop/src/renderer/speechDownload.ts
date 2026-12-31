// The first use of dictation: its model is downloaded once, after the user
// said so in a card over the prompt box they wanted to dictate in. The
// download is the server's (`dictation/model/download`) and goes on whatever
// is on screen; the card is with the box it was asked for, or, once that box
// is gone, with another that shows.
import { useSyncExternalStore } from 'react';
import type { DictationModel, DictationModelError } from '../protocol/types.gen';

/** What the card over a prompt box says. */
export type DownloadCard =
  | { is: 'asking'; total: number }
  | { is: 'downloading'; downloaded: number; total: number }
  | { is: 'ready' }
  | { is: 'stopped'; error: DictationModelError; missing: number };

export interface DownloadDeps {
  /** The model as the server last said it is. */
  model(): DictationModel | null;
  download(): Promise<void>;
  cancel(): Promise<void>;
}

export class SpeechDownload {
  /** The box the card is over. */
  private box: string | null = null;
  private readonly watchers = new Set<() => void>();
  private shown: DownloadCard | null = null;
  /** Cancel was pressed: the card goes once the server says that the download ended. */
  private cancelling = false;
  /** The server wasn't there to hear it, and may still be downloading. */
  private owed = false;

  constructor(private readonly deps: DownloadDeps) {}

  subscribe = (watcher: () => void): (() => void) => {
    this.watchers.add(watcher);
    return () => this.watchers.delete(watcher);
  };

  /** Dictation was asked for in box `key`: whether it can begin. If not, the card says what is missing. */
  wanted(key: string): boolean {
    this.cancelling = this.owed = false;
    const ready = this.deps.model()?.state === 'ready';
    this.put(ready ? null : key);
    return ready;
  }

  /** The card over box `key`: the same object until it changes. */
  card(key: string): DownloadCard | null {
    return this.box === key ? this.shown : null;
  }

  /** Box `from` is `to` now. */
  rename(from: string, to: string): void {
    if (this.box === from) this.put(to);
  }

  /** The boxes on screen are these now, the one the user is at first. */
  onScreen(keys: string[]): void {
    if (this.box !== null && keys.length && !keys.includes(this.box)) this.put(keys[0]);
  }

  /** The server said something new of the model. */
  changed(): void {
    const going = this.deps.model()?.state === 'downloading';
    if (this.owed && going) this.cancel();
    this.owed = false;
    this.put(this.cancelling && !going ? null : this.box);
  }

  /** Download, or Try again. */
  download = (): void => {
    // The card stays as it is when the server isn't there to ask.
    void this.deps.download().catch(() => {});
  };

  /** Cancel: the next click asks again. */
  cancel = (): void => {
    this.cancelling = true;
    this.owed = false;
    void this.deps
      .cancel()
      .catch(() => {
        if (!this.cancelling) return;
        this.owed = true;
        this.put(null);
      })
      .finally(() => void (this.cancelling = false));
  };

  /** Not now, or Dismiss. */
  close = (): void => this.put(null);

  private put(box: string | null): void {
    this.box = box;
    this.shown = box === null ? null : this.said();
    for (const watcher of this.watchers) watcher();
  }

  private said(): DownloadCard | null {
    const model = this.deps.model();
    if (!model) return null;
    const { downloadedBytes: downloaded, totalBytes: total, error } = model;
    if (model.state === 'ready') return { is: 'ready' };
    if (model.state === 'downloading') return { is: 'downloading', downloaded, total };
    return error ? { is: 'stopped', error, missing: total - downloaded } : { is: 'asking', total };
  }
}

export const useDownloadCard = (store: SpeechDownload, key: string): DownloadCard | null => useSyncExternalStore(store.subscribe, () => store.card(key));

/** Bytes as the card has them: 1.1 for 1,082,025,301. */
export const gigabytes = (bytes: number): string => (bytes / 1e9).toFixed(1);
