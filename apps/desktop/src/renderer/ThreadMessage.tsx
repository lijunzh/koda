// Messages between threads in the conversation: one that arrived, marked with
// where it is from and whose words are whose, and the line that says where one
// went.
import { createContext, useContext, useState } from 'react';
import type { SentThreadMessage } from '../protocol/types.gen';
import { homeShort } from './BackgroundTasks';
import { insideFolder } from './filePath';
import { reason } from './jobs';
import { OpenFile } from './Markdown';
import type { Row } from './transcript';

/** Opens a thread by its id, in the pane in front, an archived one to read; rejects with why it couldn't. */
export const OpenThread = createContext<(id: string) => Promise<void>>(async () => {});

/** Files by their whole paths, which are all that is sent of them. One in the thread's folder opens in Files. */
export function FileLinks({ files }: { files: readonly string[] }) {
  const pane = useContext(OpenFile);
  return files.map((file) => {
    const inside = pane && insideFolder(file, pane.folder);
    return (
      <div key={file}>
        {pane && inside ? (
          <button className="link inline" title={`Open ${inside} in Files`} onClick={() => pane.open(inside)}>
            {homeShort(file)}
          </button>
        ) : (
          homeShort(file)
        )}
      </div>
    );
  });
}

function ThreadLink({ id, name }: { id: string; name: string }) {
  const openThread = useContext(OpenThread);
  const [error, setError] = useState<string | null>(null);
  const open = () => {
    setError(null);
    openThread(id).catch((e: unknown) => setError(reason(e)));
  };
  return (
    <>
      <button className="link inline" onClick={open}>
        {name}
      </button>
      {error && <span className="problem"> {error}</span>}
    </>
  );
}

/** Another thread's message, which nobody typed here. */
export function Received({ row }: { row: Extract<Row, { kind: 'received' }> }) {
  const at = new Date(row.sentAt * 1000);
  return (
    <div className="row received" data-testid="received-message" data-item={row.key}>
      <span className="meta">
        From <ThreadLink id={row.fromId} name={row.from} />
        {row.project && ` · ${row.project}`} ·{' '}
        <time dateTime={at.toISOString()} title={at.toLocaleString()}>
          {at.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })}
        </time>
      </span>
      <div className="passed-text">
        {row.request && (
          <>
            <span className="meta">Your words there</span>
            <blockquote>{row.request}</blockquote>
          </>
        )}
        <span className="meta">Written by Koda</span>
        <p>{row.text}</p>
      </div>
      {row.files.length > 0 && (
        <dl className="passed-facts">
          <dt>With it</dt>
          <dd>
            <FileLinks files={row.files} />
          </dd>
        </dl>
      )}
    </div>
  );
}

/** Where a message went. */
export function Sent({ sent }: { sent: SentThreadMessage }) {
  return (
    <div className="row sent-message meta" data-testid="sent-message">
      {sent.started ? 'Started' : 'Sent to'} <ThreadLink id={sent.threadId} name={sent.threadName} />
      {sent.projectName && ` · ${sent.projectName}`}
    </div>
  );
}
