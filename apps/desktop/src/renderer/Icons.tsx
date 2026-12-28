// The app's icons: small line drawings of its own, at the size Claude Code's
// desktop app draws its sidebar and title-bar icons: an 18-pixel box, whose
// drawings come out about 14 pixels across, as Claude's do (measured from a
// capture of its window, 2026-11-29).
import type { ReactNode } from 'react';

export function Icon({ children, size = 18 }: { children: ReactNode; size?: number }) {
  return (
    <svg
      className="icon"
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.4"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden
    >
      {children}
    </svg>
  );
}

export const PlusIcon = () => (
  <Icon>
    <path d="M8 2.5v11M2.5 8h11" />
  </Icon>
);
export const SearchIcon = () => (
  <Icon>
    <circle cx="7" cy="7" r="4.2" />
    <path d="M10.2 10.2 13.5 13.5" />
  </Icon>
);
/** A month's page: Calendar. */
export const CalendarIcon = ({ size }: { size?: number }) => (
  <Icon size={size}>
    <rect x="2" y="3" width="12" height="11" rx="2" />
    <path d="M2 6.5h12M5.3 1.6v2.6M10.7 1.6v2.6" />
  </Icon>
);
/** An envelope: Mail. */
export const MailIcon = ({ size }: { size?: number }) => (
  <Icon size={size}>
    <rect x="1.8" y="3.2" width="12.4" height="9.6" rx="1.6" />
    <path d="M2.2 4.4L8 8.8l5.8-4.4" />
  </Icon>
);
/** A speech bubble: Messages. */
export const MessagesIcon = ({ size }: { size?: number }) => (
  <Icon size={size}>
    <path d="M8 2.4c3.5 0 6.2 2.2 6.2 5s-2.7 5-6.2 5c-.7 0-1.4-.1-2-.3L3 13.6l.6-2.5C2.5 10.2 1.8 8.9 1.8 7.4c0-2.8 2.7-5 6.2-5z" />
  </Icon>
);
/** A clock: scheduled jobs. */
export const ClockIcon = ({ size }: { size?: number }) => (
  <Icon size={size}>
    <circle cx="8" cy="8" r="5.7" />
    <path d="M8 4.8V8l2.2 1.5" />
  </Icon>
);
export const GearIcon = () => (
  <Icon>
    <circle cx="8" cy="8" r="2.1" />
    <path d="M8 1.8v1.7M8 12.5v1.7M1.8 8h1.7M12.5 8h1.7M3.6 3.6l1.2 1.2M11.2 11.2l1.2 1.2M12.4 3.6l-1.2 1.2M4.8 11.2l-1.2 1.2" />
  </Icon>
);
/** The side panel: a window with a column at its right. */
export const PanelIcon = () => (
  <Icon>
    <rect x="2" y="3" width="12" height="10" rx="2" />
    <path d="M10 3v10" />
  </Icon>
);
/** The activity panel: a list. */
export const ListIcon = () => (
  <Icon>
    <path d="M6 4.5h7.5M6 8h7.5M6 11.5h7.5" />
    <path d="M2.6 4.5h.3M2.6 8h.3M2.6 11.5h.3" strokeWidth="1.8" />
  </Icon>
);
export const CloseIcon = () => (
  <Icon>
    <path d="m4 4 8 8M12 4l-8 8" />
  </Icon>
);
export const ChangesIcon = () => (
  <Icon>
    <rect x="2.5" y="2.5" width="11" height="11" rx="2" />
    <path d="M8 5v3.4M6.3 6.7h3.4M6.3 10.8h3.4" />
  </Icon>
);
export const TasksIcon = () => (
  <Icon>
    <path d="m5.2 5-3 3 3 3M10.8 5l3 3-3 3" />
    <path d="m8 6.2 1.8 1.8L8 9.8 6.2 8z" />
  </Icon>
);
/** Make the side panel take the thread's width: arrows to two corners. */
export const ExpandIcon = () => (
  <Icon>
    <path d="M9.5 2.5h4v4M13.5 2.5 9 7M6.5 13.5h-4v-4M2.5 13.5 7 9" />
  </Icon>
);
/** Put a pane in a window of its own: a box with an arrow out of it. */
export const PopOutIcon = () => (
  <Icon>
    <path d="M9.5 2.5h4v4M13.5 2.5 8 8M12 9.5v3a1 1 0 0 1-1 1H3.5a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1h3" />
  </Icon>
);
/** Put it back in the side panel: an arrow into the box. */
export const DockIcon = () => (
  <Icon>
    <path d="M13.5 2.5 8 8M8 4v4h4M12 9.5v3a1 1 0 0 1-1 1H3.5a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1h3" />
  </Icon>
);
/** Keep a pane small in a corner: a line at the bottom. */
export const MinimizeIcon = () => (
  <Icon>
    <path d="M3.5 12.5h9" />
  </Icon>
);
/** Give the conversation its room back: arrows in from two corners. */
export const CollapseIcon = () => (
  <Icon>
    <path d="M13 7H9V3M9 7l4.5-4.5M3 9h4v4M7 9l-4.5 4.5" />
  </Icon>
);
/** Clear what has finished. */
export const TrashIcon = () => (
  <Icon>
    <path d="M3 4.5h10M6.5 4.5V3h3v1.5M4.5 4.5l.7 9h5.6l.7-9M6.8 7v4M9.2 7v4" />
  </Icon>
);
export const FolderIcon = ({ size = 18 }: { size?: number }) => (
  <Icon size={size}>
    <path d="M2 5.2c0-.9.7-1.6 1.6-1.6h2.5l1.5 1.6h4.8c.9 0 1.6.7 1.6 1.6v4.4c0 .9-.7 1.6-1.6 1.6H3.6c-.9 0-1.6-.7-1.6-1.6z" />
  </Icon>
);
/** A git branch: two commits on a line, one branching off. */
export const BranchIcon = () => (
  <Icon>
    <circle cx="5" cy="3.6" r="1.5" />
    <circle cx="5" cy="12.4" r="1.5" />
    <circle cx="11" cy="5.2" r="1.5" />
    <path d="M5 5.1v5.8M11 6.7c0 2.6-2.4 3-6 4.2" />
  </Icon>
);
export const ArchiveIcon = () => (
  <Icon>
    <rect x="2" y="3" width="12" height="3" rx="1" />
    <path d="M3.2 6v5.4c0 .9.7 1.6 1.6 1.6h6.4c.9 0 1.6-.7 1.6-1.6V6M6.5 9h3" />
  </Icon>
);
export const SidebarIcon = () => (
  <Icon>
    <rect x="2" y="3" width="12" height="10" rx="2" />
    <path d="M6 3v10" />
  </Icon>
);
export const BackIcon = () => (
  <Icon>
    <path d="M9.8 3.8 5.6 8l4.2 4.2" />
  </Icon>
);
export const ForwardIcon = () => (
  <Icon>
    <path d="m6.2 3.8 4.2 4.2-4.2 4.2" />
  </Icon>
);
/** The Browser's Back and Forward: arrows with a shaft, as Claude Code's
 * (14 by 12 pixels drawn), not the window's chevrons. */
export const ArrowLeftIcon = () => (
  <Icon>
    <path d="M14.2 8H1.8M6.6 2.65 1.8 8l4.8 5.35" />
  </Icon>
);
export const ArrowRightIcon = () => (
  <Icon>
    <path d="M1.8 8h12.4M9.4 2.65 14.2 8l-4.8 5.35" />
  </Icon>
);
/** Reload: a circle that ends in an arrowhead, as Claude Code's Browser. */
export const ReloadIcon = () => (
  <Icon>
    <path d="M13.4 8.4a5.4 5.4 0 1 1-1.6-4.2" />
    <path d="M12.6 1.6v3h-3" />
  </Icon>
);
/** Collapse all folders: two arrows meeting at a line. */
export const CollapseAllIcon = () => (
  <Icon>
    <path d="M2.5 8h11M5 2.8 8 5.6l3-2.8M5 13.2 8 10.4l3 2.8" />
  </Icon>
);
/** Send: Claude Code's return arrow. */
export const MicrophoneIcon = () => (
  <Icon>
    <rect x="5.8" y="1.8" width="4.4" height="7.6" rx="2.2" />
    <path d="M3.4 7.4a4.6 4.6 0 0 0 9.2 0M8 12v2.2" />
  </Icon>
);
export const ReturnIcon = () => (
  <Icon>
    <path d="M13.2 3.5v4.3c0 1-.8 1.8-1.8 1.8H3" />
    <path d="M6.2 6.3 3 9.6l3.2 3.3" />
  </Icon>
);
/** A page with its corner folded: an attached file. */
export const FileIcon = ({ size = 18 }: { size?: number }) => (
  <Icon size={size}>
    <path d="M4 2.5h5l3 3v8H4z" />
    <path d="M9 2.5v3h3" />
  </Icon>
);
/** A picture: an attached image. */
export const ImageIcon = ({ size = 18 }: { size?: number }) => (
  <Icon size={size}>
    <rect x="2.5" y="3" width="11" height="10" rx="1.6" />
    <circle cx="6" cy="6.5" r="1.1" />
    <path d="M3 12l3.5-3.5 2.5 2.5 1.8-1.8L13 11.4" />
  </Icon>
);
/** A chevron pointing down: a menu opens. 10 by 5 pixels, as Claude's beside a title. */
export const ChevronDownIcon = ({ size = 18 }: { size?: number }) => (
  <Icon size={size}>
    <path d="M4 6.5 8 10.5l4-4" />
  </Icon>
);
export const ChevronUpIcon = ({ size = 18 }: { size?: number }) => (
  <Icon size={size}>
    <path d="M4 9.5 8 5.5l4 4" />
  </Icon>
);
/** A terminal: a prompt and a line, as Claude's ">_". */
export const TerminalIcon = () => (
  <Icon>
    <path d="m3 4.5 3.5 3.5L3 11.5M8.5 12h4.5" />
  </Icon>
);
/** The browser: a globe. */
export const GlobeIcon = ({ size = 18 }: { size?: number }) => (
  <Icon size={size}>
    <circle cx="8" cy="8" r="5.5" />
    <path d="M2.5 8h11M8 2.5c-1.8 1.6-2.6 3.4-2.6 5.5s.8 3.9 2.6 5.5M8 2.5c1.8 1.6 2.6 3.4 2.6 5.5s-.8 3.9-2.6 5.5" />
  </Icon>
);
/** A side chat: a speech bubble. */
export const ChatIcon = () => (
  <Icon>
    <path d="M2.5 4.5A1.5 1.5 0 0 1 4 3h8a1.5 1.5 0 0 1 1.5 1.5v5A1.5 1.5 0 0 1 12 11H7.5L4.5 13.5V11A1.5 1.5 0 0 1 2.5 9.5z" />
  </Icon>
);
/** A chevron pointing right: a submenu, or something folded. */
export const ChevronRightIcon = ({ size = 18 }: { size?: number }) => (
  <Icon size={size}>
    <path d="M6.5 3.5 11 8l-4.5 4.5" />
  </Icon>
);
/** A pull request: a branch drawn into another. */
export const PullRequestIcon = () => (
  <Icon>
    <circle cx="4.5" cy="4" r="1.5" />
    <circle cx="4.5" cy="12" r="1.5" />
    <circle cx="11.5" cy="12" r="1.5" />
    <path d="M4.5 5.5v5M11.5 10.5v-4a2 2 0 0 0-2-2h-2M9 3 7.5 4.5 9 6" />
  </Icon>
);
/** Done, or passed. */
export const CheckIcon = ({ size = 18 }: { size?: number }) => (
  <Icon size={size}>
    <path d="M3.5 8.5 6.5 11.5 12.5 5" strokeWidth="2" />
  </Icon>
);
/** Failed. */
export const CrossIcon = ({ size = 18 }: { size?: number }) => (
  <Icon size={size}>
    <path d="M4.5 4.5l7 7M11.5 4.5l-7 7" strokeWidth="2" />
  </Icon>
);
/** An arrow out of the app: it opens in the browser. */
export const OpenOutIcon = ({ size = 18 }: { size?: number }) => (
  <Icon size={size}>
    <path d="M6 4h6v6M12 4 4.5 11.5" />
  </Icon>
);
/** Stop: a filled square. */
export const StopIcon = ({ size = 16 }: { size?: number }) => (
  <Icon size={size}>
    <rect x="4.5" y="4.5" width="7" height="7" rx="1.5" fill="currentColor" stroke="none" />
  </Icon>
);
/** Three dots in a row: more actions. 12 pixels across, as Claude's on a thread. */
export const MoreIcon = () => (
  <Icon>
    <circle cx="3.5" cy="8" r="0.75" fill="currentColor" stroke="none" />
    <circle cx="8" cy="8" r="0.75" fill="currentColor" stroke="none" />
    <circle cx="12.5" cy="8" r="0.75" fill="currentColor" stroke="none" />
  </Icon>
);
/** An MCP server: two boxes, one on the other. */
export const ServerIcon = () => (
  <Icon>
    <rect x="2.5" y="3" width="11" height="4" rx="1" />
    <rect x="2.5" y="9" width="11" height="4" rx="1" />
    <path d="M5 5h.3M5 11h.3" />
  </Icon>
);
/** A file as a page to read. */
export const EyeIcon = ({ size = 18 }: { size?: number }) => (
  <Icon size={size}>
    <path d="M1.8 8S4 3.8 8 3.8 14.2 8 14.2 8 12 12.2 8 12.2 1.8 8 1.8 8z" />
    <circle cx="8" cy="8" r="1.8" />
  </Icon>
);
/** A file as it is written. */
export const CodeIcon = ({ size = 18 }: { size?: number }) => (
  <Icon size={size}>
    <path d="M5.5 4.5 2 8l3.5 3.5M10.5 4.5 14 8l-3.5 3.5" />
  </Icon>
);
/** A note's callouts, each kind with a drawing of what Obsidian shows for it. */
const CALLOUT_DRAWINGS: Record<string, ReactNode> = {
  note: <path d="M3 13l.7-3L10.5 3.2l2.3 2.3L6 12.3z" />,
  info: <path d="M8 2.3a5.7 5.7 0 1 0 0 11.4A5.7 5.7 0 0 0 8 2.3zM8 7.3v3.4M8 5.2v.1" />,
  todo: <path d="M8 2.3a5.7 5.7 0 1 0 0 11.4A5.7 5.7 0 0 0 8 2.3zM5.5 8.2l1.8 1.8 3.3-3.6" />,
  abstract: <path d="M4 3.5h8v10H4zM6 2.5h4v2H6zM6.2 7.5h3.6M6.2 10h3.6" />,
  tip: <path d="M8 2.2c.6 2.3 3.7 3.6 3.7 7a3.7 3.7 0 0 1-7.4 0c0-1.5.8-2.4 1.5-3.2.3 1 .8 1.4 1.3 1.6C7 5.8 7 4 8 2.2z" />,
  important: <path d="M8 2.3a5.7 5.7 0 1 0 0 11.4A5.7 5.7 0 0 0 8 2.3zM8 4.8v4M8 11v.1" />,
  success: <path d="M3.5 8.5 6.5 11.5 12.5 5" />,
  question: <path d="M8 2.3a5.7 5.7 0 1 0 0 11.4A5.7 5.7 0 0 0 8 2.3zM6.4 6.5a1.6 1.6 0 1 1 2.3 1.5c-.5.2-.7.5-.7 1M8 11v.1" />,
  warning: <path d="M8 2.7 14 13H2zM8 6.7v3M8 11.3v.1" />,
  failure: <path d="M4.5 4.5l7 7M11.5 4.5l-7 7" />,
  danger: <path d="M8.7 2 3.5 9h4l-.7 5 5.2-7h-4z" />,
  bug: <path d="M5.2 6.5h5.6v3.7a2.8 2.8 0 0 1-5.6 0zM6 6.5a2 2 0 0 1 4 0M2.5 9h2.7M10.8 9h2.7M3 5.5l2.2 1.5M13 5.5 10.8 7M3.2 13l2.2-1.7M12.8 13l-2.2-1.7" />,
  example: <path d="M6 4.5h7.5M6 8h7.5M6 11.5h7.5M2.6 4.5h.3M2.6 8h.3M2.6 11.5h.3" />,
  quote: <path d="M3 10.5c2 0 3-1 3-3V5H3v3h3M9.5 10.5c2 0 3-1 3-3V5h-3v3h3" />,
};
export const CalloutIcon = ({ kind }: { kind: string }) => <Icon>{CALLOUT_DRAWINGS[kind] ?? CALLOUT_DRAWINGS.note}</Icon>;
