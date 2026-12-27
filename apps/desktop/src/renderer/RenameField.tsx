import { useState } from 'react';

/** A name being changed in a list: Enter keeps it, Esc or leaving it doesn't. */
export function RenameField({ label, name, onName, onDone }: { label: string; name: string; onName(name: string): Promise<unknown>; onDone(): void }) {
  const [text, setText] = useState(name);
  return (
    <input
      className="rename-row"
      aria-label={label}
      autoFocus
      maxLength={100}
      value={text}
      onChange={(e) => setText(e.target.value)}
      onBlur={onDone}
      onKeyDown={(e) => {
        if (e.key === 'Escape') onDone();
        if (e.key === 'Enter' && text.trim() && !e.nativeEvent.isComposing) void onName(text.trim()).finally(onDone);
      }}
    />
  );
}
