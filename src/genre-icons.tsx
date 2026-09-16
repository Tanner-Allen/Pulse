/**
 * A glyph per genre.
 *
 * Mapped rather than decorative: a music note on every tile would say nothing,
 * so each glyph stands for a family — strings, keys, decks, voice, broadcast,
 * worship, place. Genres that match nothing get the note, which is honest:
 * it means "music" and no more.
 *
 * Drawn on the same 16-unit grid as the rest of the icon set.
 */

import type React from "react";

interface GlyphProps {
  size?: number;
}

const stroke = (size: number) => ({
  width: size,
  height: size,
  viewBox: "0 0 16 16",
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 1.4,
  strokeLinecap: "round" as const,
  strokeLinejoin: "round" as const,
  "aria-hidden": true,
});

/** Rock, metal, blues, country, folk — anything built on strings. */
function Strings({ size = 16 }: GlyphProps) {
  return (
    <svg {...stroke(size)}>
      <path d="M10.6 2.2 13.8 5.4" />
      <path d="M9.2 3.6 12.4 6.8" />
      <path d="M8.4 5.2 10.8 7.6" />
      <path d="M8.4 5.2c-1.6-.5-3.4.1-4.6 1.3-1.6 1.6-1.6 4.1 0 5.7s4.1 1.6 5.7 0c1.2-1.2 1.8-3 1.3-4.6" />
      <circle cx="6.6" cy="9.4" r="1.4" />
    </svg>
  );
}

/** Classical, piano, opera, orchestral. */
function Keys({ size = 16 }: GlyphProps) {
  return (
    <svg {...stroke(size)}>
      <rect x="2.4" y="4" width="11.2" height="8" rx="1.2" />
      <path d="M5.9 4v5M9 4v5M12.1 4v5M2.4 9h11.2" />
    </svg>
  );
}

/** Dance, house, techno, electronic — the deck. */
function Deck({ size = 16 }: GlyphProps) {
  return (
    <svg {...stroke(size)}>
      <circle cx="8" cy="8" r="5.4" />
      <circle cx="8" cy="8" r="1.5" />
      <path d="M11.6 4.4 9.4 6.6" />
    </svg>
  );
}

/** Pop, hip hop, rap, vocal. */
function Voice({ size = 16 }: GlyphProps) {
  return (
    <svg {...stroke(size)}>
      <rect x="6" y="1.9" width="4" height="7.2" rx="2" />
      <path d="M4 7.4a4 4 0 0 0 8 0M8 11.4v2.6M6 14h4" />
    </svg>
  );
}

/** Radio, news, talk — broadcast itself. */
function Broadcast({ size = 16 }: GlyphProps) {
  return (
    <svg {...stroke(size)}>
      <circle cx="8" cy="6" r="1.6" />
      <path d="M4.8 2.8a4.6 4.6 0 0 0 0 6.4M11.2 2.8a4.6 4.6 0 0 1 0 6.4" />
      <path d="M7.2 7.6 5.6 13.6M8.8 7.6l1.6 6M6.3 11.6h3.4" />
    </svg>
  );
}

/** Chill, lounge, ambient, easy listening. */
function Listening({ size = 16 }: GlyphProps) {
  return (
    <svg {...stroke(size)}>
      <path d="M3 9.6V8a5 5 0 0 1 10 0v1.6" />
      <rect x="2" y="9.2" width="2.8" height="4.2" rx="1.2" />
      <rect x="11.2" y="9.2" width="2.8" height="4.2" rx="1.2" />
    </svg>
  );
}

/** Christian, gospel, worship. */
function Worship({ size = 16 }: GlyphProps) {
  return (
    <svg {...stroke(size)}>
      <path d="M8 2.2v11.6M4.6 6h6.8" />
    </svg>
  );
}

/** Latin, world, regional, national scenes. */
function Place({ size = 16 }: GlyphProps) {
  return (
    <svg {...stroke(size)}>
      <circle cx="8" cy="8" r="5.4" />
      <path d="M2.6 8h10.8M8 2.6c1.5 1.7 2.3 3.6 2.3 5.4S9.5 11.7 8 13.4C6.5 11.7 5.7 9.8 5.7 8s.8-3.7 2.3-5.4Z" />
    </svg>
  );
}

/** Experimental, ambient, drone, soundtrack. */
function Signal({ size = 16 }: GlyphProps) {
  return (
    <svg {...stroke(size)}>
      <path d="M1.8 8h2.4l1.6-4 2.4 8 1.7-5.2 1.1 2.4h3.2" />
    </svg>
  );
}

/** Anything unmatched: it means "music", and nothing more. */
function Note({ size = 16 }: GlyphProps) {
  return (
    <svg {...stroke(size)}>
      <path d="M6 12.2V4.1l6.4-1.5v8" />
      <circle cx="4.4" cy="12.4" r="1.7" />
      <circle cx="10.8" cy="10.6" r="1.7" />
    </svg>
  );
}

/** Longest keys first, so "classic rock" is strings and not classical. */
const RULES: [string[], (p: GlyphProps) => React.ReactElement][] = [
  [["talk", "news", "public radio", "college radio", "community", "radio"], Broadcast],
  [["gospel", "christian", "worship", "spiritual", "religio"], Worship],
  [
    ["classical", "opera", "orchestr", "baroque", "symphon", "piano", "chamber", "choral"],
    Keys,
  ],
  [
    ["house", "techno", "trance", "electronic", "dance", "edm", "dubstep", "drum and bass", "garage", "disco", "rave", "club"],
    Deck,
  ],
  [
    ["hip hop", "rap", "trap", "grime", "drill", "r&b", "rhythm and blues", "soul", "funk", "pop", "vocal", "k pop", "j pop"],
    Voice,
  ],
  // After Voice, so "vocal jazz" is a voice and only the rest are keys.
  [
    ["jazz", "swing", "bebop", "big band", "bossa", "fusion", "ragtime", "dixieland", "lounge jazz"],
    Keys,
  ],
  [
    ["rock", "metal", "punk", "blues", "country", "folk", "grunge", "indie", "bluegrass", "americana", "hardcore"],
    Strings,
  ],
  [
    ["chill", "lounge", "easy listening", "relax", "lo fi", "lo-fi", "smooth"],
    Listening,
  ],
  [
    ["latin", "world", "regional", "mexic", "brasil", "brazil", "reggae", "salsa", "cumbia", "afro", "arab", "asia", "japan", "india", "music of", "traditional"],
    Place,
  ],
  [
    ["ambient", "drone", "experimental", "soundtrack", "new age", "noise", "industrial"],
    Signal,
  ],
];

export function GenreGlyph({
  genre,
  size = 16,
}: {
  genre: string;
  size?: number;
}) {
  const name = genre.toLowerCase();
  for (const [keys, Glyph] of RULES) {
    if (keys.some((k) => name.includes(k))) return <Glyph size={size} />;
  }
  return <Note size={size} />;
}
