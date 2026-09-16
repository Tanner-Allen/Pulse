import { invoke } from "@tauri-apps/api/core";
import { titleCase } from "./format";

export interface Station {
  id: number;
  name: string;
  countryCode: string | null;
  codec: string | null;
  bitrate: number | null;
  votes: number;
  /** Recent tune-ins counted by the directory — closest thing to listeners. */
  clicks: number;
  tags: string[];
  /** Why this station matched — null means it matched on text alone. */
  matchedGenre: string | null;
  genreExact: boolean;
  /** Pulse knows this genre only from what the station was heard playing. */
  observedOnly: boolean;
  /** Pulse failed to reach this stream on repeated checks. */
  unreachable: boolean;
  /**
   * An explanation the generic ones cannot express — currently the artist
   * affinity, which is a share of a sound rather than a genre match. Set it
   * and `matchReason` prefers it; leave it off and nothing changes.
   */
  reason?: string;
}

export interface Genre {
  name: string;
  stations: number;
}

/** One stop on a genre route, or one genre in an artist's sound. */
export interface Step {
  genre: string;
  /** Stations for a route step; percent of the artist's sound for a vector. */
  stations: number;
}

/** A station that plays music like a given artist, and why. */
export interface Affinity {
  id: number;
  name: string;
  countryCode: string | null;
  bitrate: number | null;
  votes: number;
  /** 0..1 — the share of the artist's sound this station covers. */
  affinity: number;
  /** The genres responsible for the match. */
  shared: string[];
}

export interface Similar {
  /** What MusicBrainz matched, which is not always what was typed. */
  artist: string;
  country: string | null;
  vector: Step[];
  stations: Affinity[];
  /** Artists whose sound points the same way; similarity is 0..100. */
  similarArtists: { name: string; similarity: number }[];
  /** Real songs by those artists, observed on air — never invented. */
  songs: { artist: string; track: string; stations: number }[];
}

/** One indexed file of the local library. */
export interface LocalTrack {
  id: number;
  path: string;
  /** Parent folder relative to its root — the playlist. */
  folder: string;
  artist: string | null;
  title: string | null;
  album: string | null;
  durationSecs: number | null;
}

/** A playlist as the filesystem defines it. */
export interface LocalFolderInfo {
  name: string;
  tracks: number;
  /** cover.jpg as a data URL, when the folder has one. */
  cover: string | null;
  /** Which configured root the folder lives under; set by the caller. */
  root?: string;
}

/** Discovery seeded by the listener's own files. */
export interface Discovery {
  localArtists: number;
  recognised: number;
  artists: { name: string; because: string[] }[];
  songs: { artist: string; track: string; stations: number }[];
}

export interface MusicSources {
  roots: string[];
  soundcloudRoot: string | null;
}

export interface ScanReport {
  root: string;
  seen: number;
  added: number;
  updated: number;
  removed: number;
  unreadable: number;
  /** Set when this root could not be scanned; the others still were. */
  error: string | null;
}

/** Everything known about one song. Every field is something a source said:
 *  MusicBrainz for the recording, Pulse's own play log for the hearing. */
export interface SongInfo {
  artist: string;
  title: string;
  lengthSecs: number | null;
  /** The earliest release carrying it — not "the" album; a recording sits
   *  on many, and picking one would be a judgement dressed as a fact. */
  earliestRelease: string | null;
  /** Verbatim: "1982", "1982-05" and "1982-05-03" are different claims. */
  earliestDate: string | null;
  releaseType: string | null;
  releaseCount: number;
  /** Null means MusicBrainz was asked and had nothing. */
  mbid: string | null;
  heardOnStations: number;
  firstHeard: string | null;
  lastHeard: string | null;
  artistGenres: Step[];
}

/** What a dropped file says about itself, from its own tags. */
export interface FileIdentity {
  artist: string | null;
  title: string | null;
  album: string | null;
  durationSecs: number | null;
}

/** What a station was actually heard playing, next to what it claims. */
export interface StationProfile {
  plays: number;
  /** Plays whose artist MusicBrainz could identify — the evidence base. */
  identified: number;
  observed: { genre: string; share: number; plays: number }[];
  artists: string[];
  /** What the station SAYS it plays — the claims the heard list argues with. */
  claimed: string[];
}

export interface Country {
  code: string;
  name: string;
  stations: number;
}

export interface LibraryStats {
  stations: number;
  genres: number;
  countries: number;
  classified: number;
}

/** A station Pulse thinks you'll like, and the argument for it. */
export interface Recommendation {
  id: number;
  name: string;
  countryCode: string | null;
  bitrate: number | null;
  votes: number;
  /** Genres it shares with your profile. */
  because: string[];
  /** Genres it brings that your profile doesn't have yet. */
  newToYou: string[];
}

export interface Taste {
  /** Strongest genres, name and 0..1 weight. */
  top: [string, number][];
  homeCountry: string | null;
  stationsCounted: number;
  listensCounted: number;
}

/**
 * An artist match as a Station, so playback, saving and sorting stay one path.
 * The reason is spelled out rather than abbreviated to a bare percentage: the
 * number alone never says what it is a share of.
 */
export function affinityAsStation(match: Affinity): Station {
  const share = Math.round(match.affinity * 100);
  const genres = match.shared.slice(0, 3).map(titleCase).join(", ");
  return {
    id: match.id,
    name: match.name,
    countryCode: match.countryCode,
    codec: null,
    bitrate: match.bitrate,
    votes: match.votes,
    clicks: 0,
    tags: match.shared,
    matchedGenre: match.shared[0] ?? null,
    genreExact: false,
    observedOnly: false,
    unreachable: false,
    reason: genres
      ? `${share}% of their sound — ${genres}`
      : `${share}% of their sound`,
  };
}

/** Each runs -1..+1 and names its poles; 0 is neutral. */
export interface Sliders {
  /** -1 underground · +1 popular */
  popularity: number;
  /** -1 familiar · +1 experimental */
  adventure: number;
  /** -1 local · +1 worldwide */
  reach: number;
}

/**
 * A recommendation as a Station, so playback and history stay one path.
 * The shared genres are its tags because that is literally what they are:
 * the station's own claims, filtered to the ones that explain the match.
 */
export function recommendationAsStation(rec: Recommendation): Station {
  return {
    id: rec.id,
    name: rec.name,
    countryCode: rec.countryCode,
    codec: null,
    bitrate: rec.bitrate,
    votes: rec.votes,
    clicks: 0,
    tags: rec.because,
    matchedGenre: rec.because[0] ?? null,
    genreExact: false,
    observedOnly: false,
    unreachable: false,
  };
}

export const NEUTRAL_SLIDERS: Sliders = {
  popularity: 0,
  adventure: 0,
  reach: 0,
};

export type PlayerStatus =
  | "idle"
  | "connecting"
  | "playing"
  /** Files only: held, keeping its place and its playlist. */
  | "paused"
  | "stalled"
  | "error";

export interface PlayerState {
  status: PlayerStatus;
  stationId: number | null;
  stationName: string | null;
  countryCode: string | null;
  codec: string | null;
  bitrate: number | null;
  elapsedSecs: number;
  volume: number;
  artist: string | null;
  track: string | null;
  title: string | null;
  error: string | null;
  /** Set while a local file is playing; radio leaves it null. */
  filePath: string | null;
  /** File position — radio has elapsed time, a file has a place. */
  positionSecs: number;
  durationSecs: number | null;
  /** The EQ as the player thread holds it; survives station changes. */
  eqGains: number[];
  eqEnabled: boolean;
  /** The device audio actually leaves through; null = system default.
   *  Actual, not requested — a vanished device falls back and this says so. */
  device: string | null;
  /** Radio only: decode-ahead buffer fill, 0..1. Files read from disk. */
  bufferFill: number | null;
}

/**
 * A loader that remembers: one fetch per key for the life of the session,
 * in-flight calls coalesced, failures forgotten so they retry. `peek` gives
 * a caller the settled value synchronously, so a remounted card can render
 * its cover on the first frame instead of after a round trip. Bounded —
 * covers are data URLs, and a long session must not hoard them.
 */
function remembered<K, V>(load: (key: K) => Promise<V>, cap = 400) {
  const pending = new Map<K, Promise<V>>();
  const settled = new Map<K, V>();
  const get = (key: K): Promise<V> => {
    if (settled.has(key)) return Promise.resolve(settled.get(key) as V);
    let p = pending.get(key);
    if (!p) {
      p = load(key).then(
        (v) => {
          pending.delete(key);
          if (settled.size >= cap) settled.delete(settled.keys().next().value as K);
          settled.set(key, v);
          return v;
        },
        (e) => {
          pending.delete(key);
          throw e;
        },
      );
      pending.set(key, p);
    }
    return p;
  };
  get.peek = (key: K): V | undefined => settled.get(key);
  return get;
}

export const api = {
  search: (query: string, limit = 80) =>
    invoke<Station[]>("search", { query, limit }),
  topGenres: (limit = 18) => invoke<Genre[]>("top_genres", { limit }),
  subgenres: (genre: string) => invoke<Genre[]>("subgenres", { genre }),
  related: (genre: string) => invoke<Genre[]>("related", { genre }),
  countryGenres: (code: string) => invoke<Genre[]>("country_genres", { code }),
  suggest: (text: string) => invoke<Genre[]>("suggest", { text }),
  decades: () => invoke<Genre[]>("decades"),
  byDecade: (decade: string, limit = 80) =>
    invoke<Station[]>("by_decade", { decade, limit }),
  formats: () => invoke<Genre[]>("formats"),
  byFormat: (format: string, limit = 80) =>
    invoke<Station[]>("by_format", { format, limit }),
  countries: (limit = 40) => invoke<Country[]>("countries", { limit }),
  toggleFavourite: (stationId: number) =>
    invoke<boolean>("toggle_favourite", { stationId }),
  favourites: () => invoke<Station[]>("favourites"),
  favouriteIds: () => invoke<number[]>("favourite_ids"),
  byCountry: (code: string, limit = 80) =>
    invoke<Station[]>("by_country", { code, limit }),
  stats: () => invoke<LibraryStats>("stats"),
  popular: (limit = 12) => invoke<Station[]>("popular", { limit }),
  gems: (genre: string | null = null, limit = 12) =>
    invoke<Station[]>("gems", { genre, limit }),
  surprise: () => invoke<Station | null>("surprise"),
  taste: () => invoke<Taste>("taste"),
  forYou: (sliders: Sliders, limit = 12) =>
    invoke<Recommendation[]>("for_you", { ...sliders, limit }),
  similar: (name: string, limit = 24) =>
    invoke<Similar | null>("similar", { name, limit }),
  journey: (from: string, to: string) =>
    invoke<Step[]>("journey", { from, to }),
  stationProfile: (stationId: number) =>
    invoke<StationProfile>("station_profile", { stationId }),
  identifyFile: (path: string) =>
    invoke<FileIdentity>("identify_file", { path }),
  /** Play a file. Pass the list it came from and the player keeps going
   *  through it; omit the list and it stops after this one song. */
  playLocalFile: (path: string, queue?: string[]) =>
    invoke<void>("play_local_file", { path, queue: queue ?? null }),
  nextFile: () => invoke<void>("next_file"),
  setPaused: (paused: boolean) => invoke<void>("set_paused", { paused }),
  /** Output devices, default first, by OS name. */
  outputDevices: () => invoke<string[]>("output_devices"),
  /** Route audio to a device; null returns to the default. What is playing
   *  restarts there — a file keeps its position, a station re-dials. */
  setDevice: (device: string | null) => invoke<void>("set_device", { device }),
  prevFile: () => invoke<void>("prev_file"),
  seek: (seconds: number) => invoke<void>("seek", { seconds }),
  setEqGain: (band: number, db: number) =>
    invoke<void>("set_eq_gain", { band, db }),
  setEqEnabled: (on: boolean) => invoke<void>("set_eq_enabled", { on }),
  musicSources: () => invoke<MusicSources>("music_sources"),
  addMusicRoot: (path: string) =>
    invoke<string[]>("add_music_root", { path }),
  removeMusicRoot: (path: string) =>
    invoke<string[]>("remove_music_root", { path }),
  scanMusic: () => invoke<ScanReport[]>("scan_music"),
  localTracks: (opts: {
    root?: string | null;
    folder?: string | null;
    query?: string | null;
    limit?: number;
  }) =>
    invoke<LocalTrack[]>("local_tracks_list", {
      root: opts.root ?? null,
      folder: opts.folder ?? null,
      query: opts.query ?? null,
      limit: opts.limit ?? 500,
    }),
  localFolders: (root: string) =>
    invoke<LocalFolderInfo[]>("local_folders_list", { root }),
  localArtists: (limit = 12) =>
    invoke<{ name: string; tracks: number }[]>("local_artists_list", { limit }),
  recentTracks: (limit = 12) =>
    invoke<LocalTrack[]>("recent_tracks_list", { limit }),
  discoverMusic: (limit = 12) =>
    invoke<Discovery>("discover_music", { limit }),
  /** One lookup at most, then cached forever. Null = nothing known. */
  songInfo: (artist: string, title: string) =>
    invoke<SongInfo | null>("song_info", { artist, title }),
  trackArt: remembered((path: string) =>
    invoke<string | null>("track_art", { path }),
  ),
  artistVectorCached: (name: string) =>
    invoke<Step[] | null>("artist_vector_cached", { name }),
  stationBadge: remembered((stationId: number) =>
    invoke<{ genre: string | null; artist: string | null }>("station_badge", {
      stationId,
    }),
  ),
  scStatus: () => invoke<string>("sc_status"),
  scRun: (action: "sync" | "download", arg: string | null) =>
    invoke<void>("sc_run", { action, arg }),
  stationArt: remembered((stationId: number) =>
    invoke<string | null>("station_art", { stationId }),
  ),
  play: (stationId: number) => invoke<void>("play", { stationId }),
  stop: () => invoke<void>("stop"),
  setVolume: (volume: number) => invoke<void>("set_volume", { volume }),
  playerState: () => invoke<PlayerState>("player_state"),
};

export function formatElapsed(seconds: number): string {
  const m = Math.floor(seconds / 60);
  const s = seconds % 60;
  return `${m}:${s.toString().padStart(2, "0")}`;
}

/** The one-line reason a station is in the list. */
export function matchReason(station: Station): string {
  if (station.reason) return station.reason;
  if (station.matchedGenre) {
    const genre = titleCase(station.matchedGenre);
    // "heard playing" is a weaker claim than "says it plays", and it is the
    // one Pulse derived itself — never blur the two.
    if (station.observedOnly) return `heard playing ${genre}`;
    return station.genreExact ? `plays ${genre}` : `plays ${genre}, a subgenre`;
  }
  return station.tags.length > 0
    ? station.tags.slice(0, 4).map(titleCase).join(" · ")
    : "matched on name";
}
