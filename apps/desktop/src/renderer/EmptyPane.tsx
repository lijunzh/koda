// An empty pane as Claude Code's desktop app draws one: a large, light
// picture above what the pane would show and how to get it there.
import type { ReactNode } from 'react';

export function EmptyPane({ icon, children }: { icon: ReactNode; children: ReactNode }) {
  return (
    <div className="review-empty">
      <span className="empty-icon">{icon}</span>
      <p>{children}</p>
    </div>
  );
}
