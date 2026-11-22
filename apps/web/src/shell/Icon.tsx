/** Line icons drawn after the board design's icon set (1.5px strokes on an 18px box). */
export type IconName =
  | "boards"
  | "graph"
  | "doc"
  | "journal"
  | "projects"
  | "agents"
  | "settings"
  | "chevron"
  | "menu"
  | "close"
  | "search"
  | "share"
  | "fit"
  | "pen"
  | "keyboard"
  | "focus";

const PATHS: Record<IconName, React.ReactNode> = {
  boards: (
    <>
      <rect x="2.5" y="2.5" width="5.5" height="5.5" rx="1" />
      <rect x="10" y="2.5" width="5.5" height="5.5" rx="1" />
      <rect x="2.5" y="10" width="5.5" height="5.5" rx="1" />
      <rect x="10" y="10" width="5.5" height="5.5" rx="1" />
    </>
  ),
  graph: (
    <>
      <path d="M4.5 4.5 13.5 8.5 6 14Z" />
      <circle cx="4.5" cy="4.5" r="2" fill="currentColor" />
      <circle cx="13.5" cy="8.5" r="2" fill="currentColor" />
      <circle cx="6" cy="14" r="2" fill="currentColor" />
    </>
  ),
  doc: (
    <>
      <rect x="3.5" y="1.5" width="11" height="15" rx="1.5" />
      <path d="M6.5 6.5h5M6.5 9.5h5M6.5 12.5h3" />
    </>
  ),
  journal: (
    <>
      <path d="M4.5 2h9a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1h-9a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1Z" />
      <path d="M6.5 2v14M9 6h3.5M9 9h3.5" />
    </>
  ),
  projects: (
    <>
      <rect x="2" y="4" width="14" height="11" rx="1.5" />
      <path d="M2 7h14M6 4V2.5h6V4" />
    </>
  ),
  agents: (
    <>
      <rect x="3.5" y="5.5" width="11" height="9" rx="2" />
      <path d="M9 2v3.5M1.5 10h2M14.5 10h2" />
      <circle cx="7" cy="10" r="1" fill="currentColor" />
      <circle cx="11" cy="10" r="1" fill="currentColor" />
    </>
  ),
  settings: (
    <>
      <circle cx="9" cy="9" r="2.5" />
      <path d="M9 1.5v2.2M9 14.3v2.2M1.5 9h2.2M14.3 9h2.2M3.7 3.7l1.6 1.6M12.7 12.7l1.6 1.6M3.7 14.3l1.6-1.6M12.7 5.3l1.6-1.6" />
    </>
  ),
  chevron: <path d="m5 7 4 4 4-4" />,
  menu: <path d="M2.5 5h13M2.5 9h13M2.5 13h13" />,
  close: <path d="m4 4 10 10M14 4 4 14" />,
  search: (
    <>
      <circle cx="7.5" cy="7.5" r="5" />
      <path d="m11.5 11.5 4 4" />
    </>
  ),
  share: (
    <>
      <path d="M9 11V2.5M5.5 6 9 2.5 12.5 6" />
      <path d="M3.5 9.5v5.5h11V9.5" />
    </>
  ),
  fit: <path d="M2.5 6.5v-4h4M11.5 2.5h4v4M15.5 11.5v4h-4M6.5 15.5h-4v-4" />,
  pen: (
    <>
      <path d="m3 15 1-4 8.5-8.5a2.1 2.1 0 0 1 3 3L7 14Z" />
      <path d="m11 4 3 3" />
    </>
  ),
  keyboard: (
    <>
      <rect x="1.5" y="4.5" width="15" height="9" rx="1.5" />
      <path d="M4.5 7.5h1M8.5 7.5h1M12.5 7.5h1M5.5 10.5h7" />
    </>
  ),
  focus: (
    <>
      <circle cx="9" cy="9" r="2.5" />
      <circle cx="9" cy="9" r="6.5" strokeDasharray="2 2.5" />
    </>
  ),
};

export function Icon({ name, size = 18 }: { name: IconName; size?: number }) {
  return (
    <svg
      className="icon"
      aria-hidden="true"
      focusable="false"
      width={size}
      height={size}
      viewBox="0 0 18 18"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      {PATHS[name]}
    </svg>
  );
}
