/**
 * Display casing for genre names.
 *
 * The taxonomy stores everything folded to lower case, because that is what
 * makes matching work — "Progressive Metal", "progressive metal" and
 * "PROGRESSIVE METAL" have to be one genre. So capitalisation is a display
 * concern and lives here rather than in the data.
 */

/** Stays upper case: naive title casing turns these into nonsense. */
const ACRONYMS = new Set([
  "edm",
  "idm",
  "dnb",
  "uk",
  "us",
  "usa",
  "uk garage",
  "fm",
  "am",
  "dj",
  "mc",
  "rnb",
  "bbc",
  "npr",
  "nrj",
  "rtl",
  "srg",
  "ssr",
  "ost",
  "asmr",
  "lgbt",
  "nyc",
  "la",
  "emo",
  // Codecs and formats turn up in station tags.
  "aac",
  "mp3",
  "ogg",
  "flac",
  "wav",
  "dab",
  "hd",
  "cd",
  "tv",
]);

/** Stays lower case inside a name, but not at the start or the end. */
const MINOR = new Set([
  "a",
  "an",
  "and",
  "the",
  "of",
  "in",
  "on",
  "for",
  "to",
  "or",
  "with",
  "from",
  "de",
  "del",
  "la",
  "el",
  "y",
]);

function capitalise(word: string): string {
  if (word.length === 0) return word;
  return word[0]!.toUpperCase() + word.slice(1);
}

function castWord(word: string, isEdge: boolean): string {
  const lower = word.toLowerCase();
  if (ACRONYMS.has(lower)) return lower.toUpperCase();
  if (!isEdge && MINOR.has(lower)) return lower;
  // Hyphens and slashes start a new word: lo-fi, post-rock, black/death.
  if (/[-/]/.test(word)) {
    return word
      .split(/([-/])/)
      .map((part) =>
        part === "-" || part === "/"
          ? part
          : ACRONYMS.has(part.toLowerCase())
            ? part.toUpperCase()
            : capitalise(part.toLowerCase()),
      )
      .join("");
  }
  return capitalise(lower);
}

/** `drum and bass` → `Drum and Bass`; `edm` → `EDM`; `lo-fi` → `Lo-Fi`. */
export function titleCase(name: string): string {
  const words = name.trim().split(/\s+/).filter(Boolean);
  if (words.length === 0) return name;
  return words
    .map((word, i) => castWord(word, i === 0 || i === words.length - 1))
    .join(" ");
}

/** Tokens that describe a stream rather than a station. Mirrors STREAM_WORDS
    in `crates/pulse-core/src/normalize.rs`; the Rust side uses the same rule
    to group variants, this side uses it to name them. */
const STREAM_WORDS = new Set([
  "aac", "aacp", "aac+", "mp3", "ogg", "vorbis", "flac", "opus", "hls", "mpeg",
  "kbps", "kbit", "kb", "k", "hq", "lq", "hi", "lo", "high", "low", "quality",
  "stream", "bitrate",
]);

function isStreamToken(token: string): boolean {
  const t = token.toLowerCase();
  if (/^\d+$/.test(t)) return true;
  if (/^\d+k$/.test(t)) return true;
  return STREAM_WORDS.has(t);
}

/**
 * The station's name without its stream descriptor.
 *
 * `SomaFM Metal Detector (128k AAC)` truncated on a card to *SomaFM Metal
 * Detector (1…* — a dangling bracket where the name should end. Shelves show
 * one row per station and the bitrate lives in the metadata, so the suffix is
 * noise here. Only trailing groups made entirely of bitrate and codec tokens
 * are removed: `Radio ROKS Hard'n'Heavy [Rest] [UA]` keeps both.
 */
export function stationName(raw: string): string {
  let name = raw.trim();
  for (;;) {
    const match = /^(.*\S)\s*[([]([^()[\]]*)[)\]]$/.exec(name);
    if (!match) break;
    const tokens = match[2]!.split(/[^\p{L}\p{N}+]+/u).filter(Boolean);
    if (tokens.length === 0 || !tokens.every(isStreamToken)) break;
    name = match[1]!;
  }
  return name;
}

/** The grouping key behind {@link stationName}: same station, any bitrate. */
export function variantKey(raw: string): string {
  return [...stationName(raw)]
    .filter((c) => /[\p{L}\p{N}]/u.test(c))
    .join("")
    .toLowerCase();
}

/**
 * One row per station, keeping the best stream of each.
 *
 * The directory files each bitrate of a station as its own record with its own
 * URL, so a Jazz list showed *Radio Swiss Jazz* at rows 1 and 6 — one station
 * spending two of eighty slots. Deduplication by stream URL cannot see these
 * (the URLs differ and the rows are legitimately distinct), so lists collapse
 * them for display and keep the highest bitrate. Order is otherwise preserved:
 * this removes rows, it never reranks them.
 */
export function collapseVariants<T extends { name: string; bitrate: number | null }>(
  stations: T[],
): T[] {
  const best = new Map<string, T>();
  const order: string[] = [];
  for (const station of stations) {
    const key = variantKey(station.name);
    const held = best.get(key);
    if (!held) {
      best.set(key, station);
      order.push(key);
    } else if ((station.bitrate ?? 0) > (held.bitrate ?? 0)) {
      best.set(key, station);
    }
  }
  return order.map((key) => best.get(key)!);
}
