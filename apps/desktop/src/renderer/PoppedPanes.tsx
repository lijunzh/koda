// The popped-out Terminal and Files panes, drawn by the app rather than by
// their thread's view, so a pane's window stays open, its shell running
// and its files as they were, while another thread is on screen: a window
// of its own is beside whatever the main window shows, as Claude Code pops
// a pane out "to work across screens". Each needs only its thread's id.
// Changes, drawn from the thread's conversation, stays with the thread's
// view (`sidePanels.ts`).
import { type ReactNode, useState } from 'react';
import { FilesPane } from './FilesPane';
import type { PaneWindow } from './paneWindow';
import { dockedPane, type PaneKind, PoppedOut } from './SidePanel';
import { KEPT_POPPED, updatePanel, usePoppedWindows } from './sidePanels';
import { TerminalPane } from './TerminalPane';

function KeptPane({ threadId, kind, window }: { threadId: string; kind: PaneKind; window: PaneWindow }) {
  // The Terminal's "⋯", in the window's header.
  const [actions, setActions] = useState<ReactNode>(null);
  return (
    <PoppedOut
      kind={kind}
      window={window}
      onDock={() => updatePanel(threadId, (p) => ({ ...p, side: dockedPane(p.side, kind) }))}
      actions={actions}
    >
      {kind === 'terminal' ? <TerminalPane threadId={threadId} onActions={setActions} /> : <FilesPane threadId={threadId} comments />}
    </PoppedOut>
  );
}

export function PoppedPanes() {
  const popped = usePoppedWindows();
  return (
    <>
      {popped
        .filter((p) => KEPT_POPPED.includes(p.kind))
        .map((p) => (
          <KeptPane key={`${p.threadId}:${p.kind}`} threadId={p.threadId} kind={p.kind} window={p.window} />
        ))}
    </>
  );
}
