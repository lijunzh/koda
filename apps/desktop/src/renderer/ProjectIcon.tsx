// A project's icon and color, and the menu that picks them. Clients keep both
// in the project's metadata; one the app doesn't know shows as the first.
import { type ReactNode, useEffect, useRef, useState } from 'react';
import type { Project } from '../protocol/types.gen';
import { Icon } from './Icons';

const ICONS: Record<string, ReactNode> = {
  lines: <path d="M3 4.2h10M3 8h10M3 11.8h6" />,
  code: <path d="m5.4 4.6-3.2 3.4 3.2 3.4M10.6 4.6l3.2 3.4-3.2 3.4" />,
  cloud: <path d="M4.7 12.3h6.6a2.6 2.6 0 0 0 .3-5.2 3.7 3.7 0 0 0-7.1-.6 2.9 2.9 0 0 0 .2 5.8z" />,
  leaf: <path d="M3.2 12.8C2.4 6.6 6.2 3 13.2 2.9c.3 6.8-3.2 10-8.2 8.4M3.2 12.8c1.4-2.8 3.2-4.6 5.6-5.8" />,
  book: <path d="M8 4.2C6.6 3.1 4.7 2.8 2.4 3v9c2.3-.2 4.2.1 5.6 1.2 1.4-1.1 3.3-1.4 5.6-1.2V3c-2.3-.2-4.2.1-5.6 1.2zM8 4.2v9" />,
  bowl: <path d="M2.3 7.6h11.4a5.7 5.7 0 0 1-11.4 0zM6 13.6h4M6.2 5.2c-.8-.9.8-1.5 0-2.6M9.6 5.2c-.8-.9.8-1.5 0-2.6" />,
  home: <path d="M2.6 7.6 8 3l5.4 4.6M4.2 6.6v6.2h7.6V6.6" />,
  heart: <path d="M8 13C4.4 10.6 2.6 8.7 2.6 6.5A2.7 2.7 0 0 1 8 5.2a2.7 2.7 0 0 1 5.4 1.3C13.4 8.7 11.6 10.6 8 13z" />,
  star: <path d="m8 2.7 1.6 3.3 3.7.5-2.7 2.5.7 3.6L8 10.9l-3.3 1.7.7-3.6L2.7 6.5 6.4 6z" />,
  chart: <path d="M2.8 2.8v10.4h10.4M5.6 10.4V8M8.4 10.4V5M11.2 10.4V6.6" />,
  flask: <path d="M6.2 2.8h3.6M6.8 2.8v3.6L3.3 12a.9.9 0 0 0 .8 1.3h7.8a.9.9 0 0 0 .8-1.3L9.2 6.4V2.8M5 9.6h6" />,
  music: <path d="M6 11.8V3.8l6.4-1.2v8M6 11.8a1.7 1.7 0 1 1-3.4 0 1.7 1.7 0 0 1 3.4 0zM12.4 10.6a1.7 1.7 0 1 1-3.4 0 1.7 1.7 0 0 1 3.4 0z" />,
  camera: <path d="M2.4 5.4h2.5l1.1-1.6h4l1.1 1.6h2.5v7H2.4zM10.2 8.8a2.2 2.2 0 1 1-4.4 0 2.2 2.2 0 0 1 4.4 0z" />,
  wallet: <path d="M2.6 4.6h9.2a1.4 1.4 0 0 1 1.4 1.4v5.6a1.4 1.4 0 0 1-1.4 1.4H4a1.4 1.4 0 0 1-1.4-1.4zM10.4 8.8h.1M2.6 4.6 9.4 2.8v1.8" />,
};
const COLORS = ['blue', 'orange', 'green', 'purple', 'amber', 'red'] as const;

/** What a project looks like. */
export interface Looks {
  icon: string;
  color: string;
}

export const NEW_LOOKS: Looks = { icon: 'lines', color: 'blue' };

/** What `project` looks like, as far as the app knows it. */
export function looksOf(project: Pick<Project, 'metadata'>): Looks {
  const { icon, color } = project.metadata;
  return {
    icon: icon && Object.hasOwn(ICONS, icon) ? icon : NEW_LOOKS.icon,
    color: COLORS.some((c) => c === color) ? color : NEW_LOOKS.color,
  };
}

export function ProjectIcon({ looks, size }: { looks: Looks; size?: number }) {
  return (
    <span className={`project-icon ${looks.color}`} aria-hidden>
      <Icon size={size}>{ICONS[looks.icon]}</Icon>
    </span>
  );
}

/** A button with the icon that opens the choice of icons and colors. */
export function LooksPicker({ looks, onLooks }: { looks: Looks; onLooks(looks: Looks): void }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (!open) return;
    const outside = (e: MouseEvent) => {
      if (!anchor.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      // The choice's alone: the dialog around it stays.
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
    };
    window.addEventListener('mousedown', outside);
    window.addEventListener('keydown', onKey, true);
    return () => {
      window.removeEventListener('mousedown', outside);
      window.removeEventListener('keydown', onKey, true);
    };
  }, [open]);
  return (
    <span className="menu-anchor" ref={anchor}>
      <button type="button" className="looks-button" aria-label="Icon and color" title="Icon and color" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        <ProjectIcon looks={looks} />
      </button>
      {open && (
        <div className="menu anchored looks" role="group" aria-label="Icon and color">
          <div className="looks-icons">
            {Object.keys(ICONS).map((icon) => (
              <button key={icon} type="button" aria-label={icon} aria-pressed={icon === looks.icon} onClick={() => onLooks({ ...looks, icon })}>
                <ProjectIcon looks={{ ...looks, icon }} />
              </button>
            ))}
          </div>
          <div className="looks-colors">
            {COLORS.map((color) => (
              <button
                key={color}
                type="button"
                className={`project-icon ${color}`}
                aria-label={color}
                aria-pressed={color === looks.color}
                onClick={() => onLooks({ ...looks, color })}
              />
            ))}
          </div>
        </div>
      )}
    </span>
  );
}
