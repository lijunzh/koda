// The popped-out Terminal and Files panes, drawn by the app rather than by
// their session's view, so a pane's window stays open, its shell running
// and its files as they were, while another session is on screen: a window
// of its own is beside whatever the main window shows, as Claude Code pops
// a pane out "to work across screens". Each needs only its session's id.
// Changes, drawn from the session's conversation, stays with the session's
// view (`sidePanels.ts`).
import { type ReactNode, useState } from 'react';
import { FilesPane } from './FilesPane';
import type { PaneWindow } from './paneWindow';
import { dockedPane, type PaneKind, PoppedOut } from './SidePanel';
import { KEPT_POPPED, updatePanel, usePoppedWindows } from './sidePanels';
import { TerminalPane } from './TerminalPane';

function KeptPane({ sessionId, kind, window }: { sessionId: string; kind: PaneKind; window: PaneWindow }) {
  // The Terminal's "⋯", in the window's header.
  const [actions, setActions] = useState<ReactNode>(null);
  return (
    <PoppedOut
      kind={kind}
      window={window}
      onDock={() => updatePanel(sessionId, (p) => ({ ...p, side: dockedPane(p.side, kind) }))}
      actions={actions}
    >
      {kind === 'terminal' ? <TerminalPane sessionId={sessionId} onActions={setActions} /> : <FilesPane sessionId={sessionId} comments />}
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
          <KeptPane key={`${p.sessionId}:${p.kind}`} sessionId={p.sessionId} kind={p.kind} window={p.window} />
        ))}
    </>
  );
}
