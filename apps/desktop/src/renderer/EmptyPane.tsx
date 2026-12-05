// An empty pane as Claude Code's desktop app draws one: what would show
// here, dark, over a grey line on how it gets there. Browser and Files add
// a large, light picture above (their own markup); Changes has none.
import type { ReactNode } from 'react';

export function EmptyPane({ title, children }: { title: ReactNode; children?: ReactNode }) {
  return (
    <div className="review-empty">
      <p className="empty-title">{title}</p>
      {children && <p>{children}</p>}
    </div>
  );
}
