// The card over the prompt box when dictation is used for the first time.
import type { ReactNode } from 'react';
import type { DictationModelError } from '../protocol/types.gen';
import { type DownloadCard, gigabytes, type SpeechDownload } from './speechDownload';

/** What the server leaves free on the disk beside the model (`ROOM` in `koda-server/src/dictation/model.rs`). */
const ROOM = 200 * 1024 * 1024;

const STOPPED: Record<DictationModelError, (missing: number) => string> = {
  connection: () => 'Check your internet connection.',
  diskSpace: (missing) => `Koda needs ${gigabytes(missing + ROOM)} GB of free disk space.`,
  damaged: () => 'The file arrived damaged.',
  storage: () => 'Koda couldn’t save the file.',
};

const TITLES: Record<DownloadCard['is'], string> = {
  asking: 'Download speech recognition?',
  downloading: 'Downloading speech recognition',
  ready: 'Dictation is ready',
  stopped: 'The download stopped',
};

/** For a screen reader. */
export const announced = (card: DownloadCard): string => (card.is === 'stopped' ? `${TITLES.stopped}. ${STOPPED[card.error](card.missing)}` : TITLES[card.is]);

/** `onPressed`: one of its buttons was, which may be gone with that. */
export function SpeechDownloadCard({ card, store, onPressed }: { card: DownloadCard; store: SpeechDownload; onPressed(): void }) {
  const later = <button onClick={store.close}>Not now</button>;
  const go = (label: string) => (
    <button className="primary" onClick={store.download}>
      {label}
    </button>
  );
  const [says, buttons] = ((): [ReactNode, ReactNode] => {
    switch (card.is) {
      case 'asking':
        return [
          `${gigabytes(card.total)} GB, once. English only. It runs on this Mac, so your voice stays here. It uses about 1.9 GB of memory while you dictate and for a few minutes after.`,
          <>
            {later}
            {go('Download')}
          </>,
        ];
      case 'downloading':
        return [`${gigabytes(card.downloaded)} of ${gigabytes(card.total)} GB`, <button onClick={store.cancel}>Cancel</button>];
      case 'ready':
        return ['Click the microphone or press ⌘D.', <button onClick={store.close}>Dismiss</button>];
      case 'stopped':
        return [
          STOPPED[card.error](card.missing),
          <>
            {later}
            {go('Try again')}
          </>,
        ];
    }
  })();
  const percent = card.is === 'downloading' && card.total ? Math.min(100, Math.floor((card.downloaded / card.total) * 100)) : 0;
  return (
    <div className="speech-download" role="group" aria-label={TITLES[card.is]} data-testid="speech-download">
      <div className="speech-download-says">
        <strong>{TITLES[card.is]}</strong>
        <p>{says}</p>
        {card.is === 'downloading' && (
          <div className="download-bar" role="progressbar" aria-label="Download" aria-valuenow={percent} aria-valuemin={0} aria-valuemax={100}>
            <div style={{ width: `${percent}%` }} />
          </div>
        )}
      </div>
      <div className="speech-download-buttons" onClick={onPressed}>
        {buttons}
      </div>
    </div>
  );
}
