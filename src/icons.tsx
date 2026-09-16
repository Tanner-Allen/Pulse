/**
 * Inline SVG only — no icon font, no emoji. Drawn on a 16-unit grid with a 1.5
 * stroke so each stays legible at the size it is actually used.
 */

interface IconProps {
  size?: number;
}

const base = (size: number) => ({
  width: size,
  height: size,
  viewBox: "0 0 16 16",
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 1.5,
  strokeLinecap: "round" as const,
  strokeLinejoin: "round" as const,
  "aria-hidden": true,
});

const solid = (size: number) => ({
  width: size,
  height: size,
  viewBox: "0 0 16 16",
  fill: "currentColor",
  "aria-hidden": true,
});

export function PlayIcon({ size = 14 }: IconProps) {
  return (
    <svg {...solid(size)}>
      <path d="M4.6 3.1v9.8a.5.5 0 0 0 .77.42l7.4-4.9a.5.5 0 0 0 0-.84l-7.4-4.9a.5.5 0 0 0-.77.42Z" />
    </svg>
  );
}

export function PauseIcon({ size = 14 }: IconProps) {
  return (
    <svg {...solid(size)}>
      <rect x="4" y="3" width="3" height="10" rx="1" />
      <rect x="9" y="3" width="3" height="10" rx="1" />
    </svg>
  );
}

export function StopIcon({ size = 14 }: IconProps) {
  return (
    <svg {...solid(size)}>
      <rect x="3.5" y="3.5" width="9" height="9" rx="1.5" />
    </svg>
  );
}

export function SearchIcon({ size = 16 }: IconProps) {
  return (
    <svg {...base(size)}>
      <circle cx="7.2" cy="7.2" r="4.2" />
      <path d="m10.4 10.4 2.6 2.6" />
    </svg>
  );
}

export function HomeIcon({ size = 16 }: IconProps) {
  return (
    <svg {...base(size)}>
      <path d="M2.6 7.1 8 2.7l5.4 4.4V13a.6.6 0 0 1-.6.6H3.2a.6.6 0 0 1-.6-.6Z" />
    </svg>
  );
}

export function LibraryIcon({ size = 16 }: IconProps) {
  return (
    <svg {...base(size)}>
      <path d="M2.6 2.8v10.4M6 2.8v10.4M9.6 3.4l3.6 9.8" />
    </svg>
  );
}

export function SpeakerIcon({ size = 15 }: IconProps) {
  return (
    <svg {...base(size)}>
      <path d="M8.5 3 5 5.8H2.8v4.4H5L8.5 13V3Z" />
      <path d="M11 6.2a2.6 2.6 0 0 1 0 3.6" />
    </svg>
  );
}

/** Previous station in this session's history. */
export function PrevIcon({ size = 15 }: IconProps) {
  return (
    <svg {...solid(size)}>
      <rect x="3" y="3.4" width="1.9" height="9.2" rx="0.9" />
      <path d="M12.6 3.6v8.8a.5.5 0 0 1-.77.42L5.9 8.42a.5.5 0 0 1 0-.84l5.93-4.4a.5.5 0 0 1 .77.42Z" />
    </svg>
  );
}

/** Next discovery, not next in a queue — radio has no queue. */
export function NextIcon({ size = 15 }: IconProps) {
  return (
    <svg {...solid(size)}>
      <path d="M3.4 3.6v8.8a.5.5 0 0 0 .77.42l5.93-4.4a.5.5 0 0 0 0-.84L4.17 3.18a.5.5 0 0 0-.77.42Z" />
      <rect x="11.1" y="3.4" width="1.9" height="9.2" rx="0.9" />
    </svg>
  );
}

/** Surprise: a random high-quality station. Spotify's shuffle, made honest. */
export function SurpriseIcon({ size = 15 }: IconProps) {
  return (
    <svg {...base(size)}>
      <path d="M2.4 4.2h2.3c1 0 1.6.5 2.2 1.4l2.2 3.4c.6.9 1.2 1.4 2.2 1.4h2.3" />
      <path d="M2.4 11.8h2.3c1 0 1.6-.5 2.2-1.4M9.1 6.2c.6-.9 1.2-1.4 2.2-1.4h2.3" />
      <path d="m11.9 2.9 1.7 1.9-1.7 1.9M11.9 9.2l1.7 1.9-1.7 1.9" />
    </svg>
  );
}

/**
 * Artist affinity: one source radiating to others. A plain "people" mark read
 * as a contacts list at 15px, which is the wrong idea entirely.
 */
export function SimilarIcon({ size = 15 }: IconProps) {
  return (
    <svg {...base(size)}>
      <circle cx="8" cy="8" r="2.1" />
      <path d="M11.6 4.4a5 5 0 0 1 0 7.2M4.4 11.6a5 5 0 0 1 0-7.2" />
      <path d="M13.8 2.2a8 8 0 0 1 0 11.6M2.2 13.8a8 8 0 0 1 0-11.6" />
    </svg>
  );
}

/// Three vertical slider stems at different heights — the universal EQ mark.
export function EqIcon({ size = 15 }: IconProps) {
  return (
    <svg {...base(size)}>
      <path d="M4 2.6v10.8M8 2.6v10.8M12 2.6v10.8" />
      <circle cx="4" cy="10.2" r="1.7" fill="currentColor" stroke="none" />
      <circle cx="8" cy="5.4" r="1.7" fill="currentColor" stroke="none" />
      <circle cx="12" cy="8.4" r="1.7" fill="currentColor" stroke="none" />
    </svg>
  );
}

/// An eighth note — the local music section.
export function NoteIcon({ size = 15 }: IconProps) {
  return (
    <svg {...base(size)}>
      <path d="M6 12.4V4.2l6-1.4v7.8" />
      <circle cx="4.2" cy="12.4" r="1.8" />
      <circle cx="10.2" cy="10.6" r="1.8" />
    </svg>
  );
}

/// A cloud with a down arrow — the downloader's archive.
export function CloudIcon({ size = 15 }: IconProps) {
  return (
    <svg {...base(size)}>
      <path d="M4.6 11.2a2.8 2.8 0 0 1-.3-5.6 3.6 3.6 0 0 1 7-.8 2.6 2.6 0 0 1 .5 5.1" />
      <path d="M8 8.4v4.6m0 0-1.8-1.8M8 13l1.8-1.8" />
    </svg>
  );
}

export function PanelIcon({ size = 15 }: IconProps) {
  return (
    <svg {...base(size)}>
      <rect x="2.4" y="3.2" width="11.2" height="9.6" rx="1.4" />
      <path d="M10.2 3.2v9.6" />
    </svg>
  );
}

export function HeartIcon({ size = 15, filled = false }: IconProps & { filled?: boolean }) {
  return (
    <svg {...(filled ? solid(size) : base(size))}>
      <path d="M8 13.4S2.2 10 2.2 6.2a2.9 2.9 0 0 1 5.1-1.9l.7.8.7-.8a2.9 2.9 0 0 1 5.1 1.9C13.8 10 8 13.4 8 13.4Z" />
    </svg>
  );
}

export function QueueIcon({ size = 15 }: IconProps) {
  return (
    <svg {...base(size)}>
      <path d="M2.6 4h7.6M2.6 7.4h7.6M2.6 10.8h5" />
      <path d="M12.4 6.6v6M10.4 12.6a1.3 1.3 0 1 0 2.6 0" />
    </svg>
  );
}

export function AddIcon({ size = 14 }: IconProps) {
  return (
    <svg {...base(size)}>
      <path d="M8 3.4v9.2M3.4 8h9.2" />
    </svg>
  );
}

export function BackIcon({ size = 16 }: IconProps) {
  return (
    <svg {...base(size)}>
      <path d="M9.8 3.4 5.2 8l4.6 4.6" />
    </svg>
  );
}

export function ForwardIcon({ size = 16 }: IconProps) {
  return (
    <svg {...base(size)}>
      <path d="M6.2 3.4 10.8 8l-4.6 4.6" />
    </svg>
  );
}

export function GridIcon({ size = 15 }: IconProps) {
  return (
    <svg {...base(size)}>
      <rect x="2.6" y="2.6" width="4.6" height="4.6" rx="1" />
      <rect x="8.8" y="2.6" width="4.6" height="4.6" rx="1" />
      <rect x="2.6" y="8.8" width="4.6" height="4.6" rx="1" />
      <rect x="8.8" y="8.8" width="4.6" height="4.6" rx="1" />
    </svg>
  );
}

/**
 * The mark: a signal crossing a band — a pulse and a level reading at once.
 * Matches src-tauri/icons/icon.svg, which is the master.
 */
export function PulseMark({ size = 18 }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 32 32"
      fill="none"
      stroke="currentColor"
      strokeWidth={3}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden
    >
      <path d="M2 16 H8 L11.5 6 L16 26 L19.5 13 L22 19 H30" />
    </svg>
  );
}
