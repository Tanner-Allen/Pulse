import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import {
  affinityAsStation,
  api,
  formatElapsed,
  matchReason,
  NEUTRAL_SLIDERS,
  recommendationAsStation,
  type Country,
  type Genre,
  type LibraryStats,
  type PlayerState,
  type Recommendation,
  type Similar,
  type Sliders,
  type Step,
  type Station,
  type StationProfile,
  type Discovery,
  type LocalFolderInfo,
  type LocalTrack,
  type Taste,
} from "./api";
import {
  BrowseGrid,
  ChipRow,
  CommandPalette,
  type Command,
  EqPanel,
  ForYouShelf,
  GenreCover,
  GenreTile,
  Shelf,
  StationArt,
  useFitCount,
} from "./components";
import { FolderCard, MusicSection, TrackCard } from "./sections";
import { useCoverColour } from "./cover-colour";
import { collapseVariants, stationName, titleCase } from "./format";
import {
  AddIcon,
  BackIcon,
  ForwardIcon,
  HeartIcon,
  HomeIcon,
  QueueIcon,
  LibraryIcon,
  NextIcon,
  NoteIcon,
  PanelIcon,
  PauseIcon,
  PlayIcon,
  PrevIcon,
  PulseMark,
  SearchIcon,
  SpeakerIcon,
  SimilarIcon,
  SurpriseIcon,
} from "./icons";

const IDLE_PLAYER: PlayerState = {
  status: "idle",
  stationId: null,
  stationName: null,
  countryCode: null,
  codec: null,
  bitrate: null,
  elapsedSecs: 0,
  volume: 0.7,
  artist: null,
  track: null,
  title: null,
  error: null,
  filePath: null,
  positionSecs: 0,
  durationSecs: null,
  eqGains: Array(10).fill(0),
  eqEnabled: false,
  device: null,
  bufferFill: null,
};

type View =
  | { kind: "home" }
  | { kind: "genre"; name: string }
  | { kind: "country"; code: string; name: string }
  | { kind: "decade"; decade: string }
  | { kind: "format"; format: string }
  | { kind: "search"; query: string }
  | { kind: "artist"; name: string };

type Facet = "genres" | "countries" | "decades" | "talk" | "saved";

/**
 * Sorting is a re-order of rows already fetched, not a new query: a result
 * set is at most 200 rows and the ranking that produced it lives in Rust.
 * `relevance` is the order the search returned, so it is the absence of a
 * comparator rather than one more of them.
 */
type SortKey = "relevance" | "listeners" | "quality" | "name" | "country";

const SORTS: Record<SortKey, ((a: Station, b: Station) => number) | null> = {
  relevance: null,
  listeners: (a, b) => b.clicks - a.clicks || b.votes - a.votes,
  quality: (a, b) => (b.bitrate ?? 0) - (a.bitrate ?? 0),
  name: (a, b) => a.name.localeCompare(b.name),
  // Unknown sorts last rather than first, whichever way the codes compare.
  country: (a, b) =>
    (a.countryCode ?? "￿").localeCompare(b.countryCode ?? "￿"),
};

/** Sorts that mean "biggest first"; the rest read A→Z. */
const DESCENDING: SortKey[] = ["listeners", "quality"];

/** A column header that sorts by its own column. */
function SortTh({
  k,
  sort,
  onSort,
  className,
  children,
}: {
  k: SortKey;
  sort: SortKey;
  onSort: (key: SortKey) => void;
  className?: string;
  children: ReactNode;
}) {
  const active = sort === k;
  return (
    <th
      className={className}
      aria-sort={
        !active ? "none" : DESCENDING.includes(k) ? "descending" : "ascending"
      }
    >
      <button className="sort-btn" data-active={active} onClick={() => onSort(k)}>
        {children}
      </button>
    </th>
  );
}

/** Three places. Home is the front door — the listener's own music and what
 * it points at, nothing else. Radio is the discovery instrument with its own
 * landing page and browse tree. Music is the library's working view. They are
 * deliberately not views of each other; only the player bar and EQ are
 * global — one thread, one pair of speakers. */
type Section = "home" | "radio" | "music";

export default function App() {
  const [section, setSection] = useState<Section>("home");
  const [history, setHistory] = useState<View[]>([{ kind: "home" }]);
  const [cursor, setCursor] = useState(0);
  const view = history[cursor] ?? { kind: "home" };

  const [query, setQuery] = useState("");
  const [fetched, setFetched] = useState<Station[]>([]);
  const [sort, setSort] = useState<SortKey>("relevance");
  // Everything downstream — keyboard selection, the play-first button, the
  // count — reads this, so sorting cannot desynchronise the list from itself.
  const results = useMemo(() => {
    const cmp = SORTS[sort];
    return cmp ? [...fetched].sort(cmp) : fetched;
  }, [fetched, sort]);
  const [popular, setPopular] = useState<Station[]>([]);
  const [gems, setGems] = useState<Station[]>([]);
  const [taste, setTaste] = useState<Taste | null>(null);
  const [forYou, setForYou] = useState<Recommendation[]>([]);
  const [sliders, setSliders] = useState<Sliders>(NEUTRAL_SLIDERS);
  const [genres, setGenres] = useState<Genre[]>([]);
  const [countries, setCountries] = useState<Country[]>([]);
  const [decadesList, setDecadesList] = useState<Genre[]>([]);
  const [formatsList, setFormatsList] = useState<Genre[]>([]);
  /** One country's radio, picked once a session and never your own. */
  const [world, setWorld] = useState<{
    country: Country;
    stations: Station[];
  } | null>(null);
  const [facet, setFacet] = useState<Facet>("genres");
  const [children, setChildren] = useState<Genre[]>([]);
  /** Onward paths for the current view — related genres, or a country's own. */
  const [onward, setOnward] = useState<Genre[]>([]);
  /** Escape hatches for a search that found nothing. */
  const [suggested, setSuggested] = useState<Genre[]>([]);
  /**
   * The artist behind an artist view. Null while the lookup is in flight,
   * which is a real wait: an unknown name costs a MusicBrainz round trip.
   */
  const [artist, setArtist] = useState<Similar | null>(null);
  const [artistBusy, setArtistBusy] = useState(false);
  /** Set when MusicBrainz has no confident match — not an error, an answer. */
  const [artistMiss, setArtistMiss] = useState<string | null>(null);
  /**
   * How the genre on screen connects to what this listener actually plays.
   * Empty unless there is a taste profile and a route worth drawing.
   */
  const [route, setRoute] = useState<Step[]>([]);
  /** What the playing station has been *heard* playing — the whole thesis. */
  const [profile, setProfile] = useState<StationProfile | null>(null);
  /** A file is being dragged over the window right now. */
  const [dropping, setDropping] = useState(false);
  /** The last song dropped in, so the artist view can offer to play it. */
  const [droppedFile, setDroppedFile] = useState<{
    path: string;
    title: string | null;
  } | null>(null);
  /** A radio navigation is in flight — the click must acknowledge itself
   * instantly even when the first cold read costs seconds. */
  const [navBusy, setNavBusy] = useState(false);
  /** Playlist cards for the home page's library shelf. */
  const [homeFolders, setHomeFolders] = useState<LocalFolderInfo[]>([]);
  /** Output devices, fetched when the picker is opened. */
  const [devices, setDevices] = useState<string[]>([]);
  /** Songs for the same page: home is one place, not the radio's place. */
  const [homeTracks, setHomeTracks] = useState<LocalTrack[]>([]);
  /** What the library points at — the taste-seeded half of home. Fetched
   * after the shelves render; the 2s query must never hold the page. */
  const [homeDiscovery, setHomeDiscovery] = useState<Discovery | null>(null);
  /** A jump into the Music section with a playlist open; keyed remount. */
  const [musicJump, setMusicJump] = useState<{
    folder: string;
    key: number;
  } | null>(null);
  /** The playing local file's artist sound, cache-only; null = no card. */
  const [localVector, setLocalVector] = useState<Step[] | null>(null);
  /** The playing file's embedded cover, so the panel is not text alone. */
  const [fileArt, setFileArt] = useState<string | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  /** Where focus came from, so closing the palette can put it back. */
  const paletteReturn = useRef<HTMLElement | null>(null);
  /** The focus fallback when there is nowhere to return to. */
  const mainRef = useRef<HTMLElement | null>(null);
  /** How many playlist cards fit the library shelf at this width. */
  const [libraryShelfRef, libraryFit] = useFitCount();
  const [stats, setStats] = useState<LibraryStats | null>(null);
  const [player, setPlayer] = useState<PlayerState>(IDLE_PLAYER);
  const [selected, setSelected] = useState(0);
  const [error, setError] = useState<string | null>(null);
  // Null means "follow the music": the now-playing panel has nothing to say
  // until something is playing, and 300px of "pick a station" is 300px the
  // shelves could have used. Once the listener works the toggle themselves,
  // their choice stands for the session.
  const [panelPref, setPanelPref] = useState<boolean | null>(null);
  // A file is also something playing. Keying this on stationId alone hid the
  // entire file branch by default, and collapsed the panel mid-click when a
  // listener went from a station to a song.
  const showPanel =
    panelPref ?? (player.stationId !== null || player.filePath !== null);
  const [played, setPlayed] = useState<Station[]>([]);
  const [coverSrc, setCoverSrc] = useState<string | null>(null);
  const [scrolled, setScrolled] = useState(false);
  const [saved, setSaved] = useState<Set<number>>(new Set());
  const [savedStations, setSavedStations] = useState<Station[]>([]);
  /** Stations lined up to play next. Radio never ends, so the queue is
      advanced by the user pressing next rather than by a track finishing. */
  const [queue, setQueue] = useState<Station[]>([]);

  const sortProps = { sort, onSort: setSort };

  const searchRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const wash = useCoverColour(coverSrc);

  const go = useCallback(
    (next: View) => {
      setHistory((h) => [...h.slice(0, cursor + 1), next].slice(-40));
      setCursor((c) => Math.min(c + 1, 39));
      setCoverSrc(null);
      setScrolled(false);
      listRef.current?.scrollTo({ top: 0 });
    },
    [cursor],
  );

  useEffect(() => {
    api.stats().then(setStats).catch((e) => setError(String(e)));
    api.topGenres(1000).then(setGenres).catch((e) => setError(String(e)));
    api.countries().then(setCountries).catch((e) => setError(String(e)));
    api.decades().then(setDecadesList).catch(() => {});
    api.formats().then(setFormatsList).catch(() => {});
    api.popular()
      .then((h) => setPopular(collapseVariants(h)))
      .catch((e) => setError(String(e)));
    api.gems()
      .then((h) => setGems(collapseVariants(h)))
      .catch(() => {});
    api
      .favouriteIds()
      .then((ids) => setSaved(new Set(ids)))
      .catch((e) => setError(String(e)));
    api.favourites().then(setSavedStations).catch(() => {});
  }, []);

  // The radio home shows the library's playlists too — his music and the
  // radio, one home. Covers come from the archive itself.
  useEffect(() => {
    let alive = true;
    void (async () => {
      try {
        const sources = await api.musicSources();
        if (!sources.soundcloudRoot) return;
        const folders = await api.localFolders(sources.soundcloudRoot);
        // Fetch a row's worth and a bit; how many are shown is a question
        // about the width, answered at render.
        if (alive) setHomeFolders(folders.slice(0, 12));
        const recent = await api.recentTracks(12);
        if (alive) setHomeTracks(recent);
        // Last, because it is the slow one: everything above is on screen
        // while this thinks.
        const found = await api.discoverMusic(10);
        if (alive && found.artists.length > 0) setHomeDiscovery(found);
      } catch {
        // No library yet — the shelf simply does not render.
      }
    })();
    return () => {
      alive = false;
    };
  }, []);

  // Changing station ends a session, and an ended session is new evidence
  // about what this listener likes. Also covers the first load, when there is
  // no station and the stored profile is read once.
  useEffect(() => {
    api.taste().then(setTaste).catch(() => {});
  }, [player.stationId]);

  // The playing file's own embedded cover -- one read per file, and a file
  // without artwork falls back to the same tile the track cards use.
  useEffect(() => {
    setFileArt(null);
    if (!player.filePath) return;
    let alive = true;
    api
      .trackArt(player.filePath)
      .then((src) => alive && setFileArt(src))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [player.filePath]);

  // The playing file's artist, from cache only: this must never cost a
  // network trip, and an artist Pulse has not met simply shows no card.
  useEffect(() => {
    setLocalVector(null);
    if (!player.filePath || !player.artist) return;
    let alive = true;
    api
      .artistVectorCached(player.artist)
      .then((v) => alive && setLocalVector(v))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [player.filePath, player.artist]);

  // What the station on air has actually been heard playing. Cleared first, so
  // the panel never shows the previous station's evidence under a new name.
  useEffect(() => {
    setProfile(null);
    const id = player.stationId;
    if (!id) return;
    let live = true;
    api
      .stationProfile(id)
      .then((p) => live && setProfile(p))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [player.stationId]);

  // Recommendations are refetched rather than re-sorted here: the ranking
  // lives in Rust, where it is tested.
  useEffect(() => {
    if (!taste || taste.stationsCounted === 0) {
      setForYou([]);
      return;
    }
    let alive = true;
    api
      .forYou(sliders)
      .then((recs) => alive && setForYou(recs))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [sliders, taste]);

  // Somewhere else, once per session. Picked from countries big enough to
  // fill a shelf, and never the one you already listen to.
  useEffect(() => {
    if (world || countries.length === 0) return;
    const pool = countries.filter(
      (c) => c.stations >= 50 && c.code !== taste?.homeCountry,
    );
    const pick = pool[Math.floor(Math.random() * pool.length)];
    if (!pick) return;
    api
      .byCountry(pick.code, 12)
      .then((hits) =>
        setWorld({ country: pick, stations: collapseVariants(hits) }),
      )
      .catch(() => {});
  }, [countries, taste?.homeCountry, world]);

  // A search that found nothing must still offer somewhere to go: the
  // closest genre names stand in for the results that did not exist.
  useEffect(() => {
    if (view.kind !== "search" || results.length > 0) {
      setSuggested([]);
      return;
    }
    let alive = true;
    api
      .suggest(view.query)
      .then((hits) => alive && setSuggested(hits))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [view, results.length]);

  // The transport is the only thing that changes without the user acting.
  useEffect(() => {
    let alive = true;
    const tick = () =>
      api
        .playerState()
        .then((s) => {
          if (!alive) return;
          const key = JSON.stringify(s);
          setPlayer((prev) => (JSON.stringify(prev) === key ? prev : s));
        })
        .catch(() => {});
    tick();
    const id = setInterval(tick, 500);
    return () => {
      alive = false;
      clearInterval(id);
    };
  }, []);

  useEffect(() => {
    const text = query.trim();
    if (!text) return;
    const id = setTimeout(() => {
      api
        .search(text)
        .then((hits) => {
          setFetched(collapseVariants(hits));
          setSort("relevance");
          setSelected(0);
          setChildren([]);
          setOnward([]);
          go({ kind: "search", query: text });
          setError(null);
        })
        .catch((e) => setError(String(e)));
    }, 140);
    return () => clearTimeout(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query]);

  const openGenre = useCallback(
    async (name: string) => {
      setQuery("");
      setNavBusy(true);
      // Most listened first for any genre — his ask, and the honest default:
      // the ranking's relevance order is invisible next to a click count.
      setSort("listeners");
      try {
        const [hits, kids, kin] = await Promise.all([
          api.search(name),
          api.subgenres(name),
          api.related(name),
        ]);
        setFetched(collapseVariants(hits));
        setChildren(kids.slice(0, 14));
        setOnward(kin);
        setSelected(0);
        go({ kind: "genre", name });
        setError(null);
        // How this connects to what the listener already plays. Only worth
        // drawing when there is a profile, the genres differ, and the route
        // is short enough to read as a path rather than a list.
        setRoute([]);
        const home = taste?.top?.[0]?.[0];
        if (home && home.toLowerCase() !== name.toLowerCase()) {
          api
            .journey(home, name)
            // Nine, not six: measured routes through this graph run 3 to 9
            // steps (rock->jazz 5, jazz->techno 7, ambient->country 9), and a
            // cap of six hid about half of them.
            .then((steps) => setRoute(steps.length > 1 && steps.length <= 9 ? steps : []))
            .catch(() => setRoute([]));
        }
      } catch (e) {
        setError(String(e));
      } finally {
        setNavBusy(false);
      }
    },
    [go, taste],
  );

  /**
   * Stations that play music like an artist. Unlike every other view this one
   * can reach the network, so it owns a busy state rather than appearing to
   * hang, and a "no confident match" answer that is not an error.
   */
  const openArtist = useCallback(
    async (name: string) => {
      const text = name.trim();
      if (!text) return;
      setQuery("");
      setChildren([]);
      setOnward([]);
      setArtist(null);
      setArtistMiss(null);
      setArtistBusy(true);
      go({ kind: "artist", name: text });
      try {
        const found = await api.similar(text);
        if (!found) {
          setFetched([]);
          setArtistMiss(text);
        } else {
          setArtist(found);
          setFetched(found.stations.map(affinityAsStation));
        }
        setSelected(0);
        setError(null);
      } catch (e) {
        setFetched([]);
        setError(String(e));
      } finally {
        setArtistBusy(false);
      }
    },
    [go],
  );

  /** A dropped file: identify it by its own tags, then open its artist. */
  const handleDroppedFile = useCallback(
    async (path: string) => {
      if (!/\.(mp3|m4a|aac|flac|wav|ogg|oga)$/i.test(path)) {
        setError("That is not an audio file Pulse can read");
        return;
      }
      try {
        const id = await api.identifyFile(path);
        if (!id.artist) {
          setError(
            "This file carries no artist tag, so it cannot be identified — tag it, or search the artist by name",
          );
          return;
        }
        setDroppedFile({ path, title: id.title });
        await openArtist(id.artist);
      } catch (e) {
        setError(String(e));
      }
    },
    [openArtist],
  );

  // Tauri delivers OS file drops as webview events with real paths — the
  // HTML5 drop API never fires while that interception is on.
  const dropHandler = useRef(handleDroppedFile);
  dropHandler.current = handleDroppedFile;

  useEffect(() => {
    let cleanup: (() => void) | undefined;
    let alive = true;
    void (async () => {
      try {
        const { getCurrentWebview } = await import("@tauri-apps/api/webview");
        const un = await getCurrentWebview().onDragDropEvent((event) => {
          const kind = event.payload.type;
          if (kind === "enter" || kind === "over") setDropping(true);
          else if (kind === "leave") setDropping(false);
          else if (kind === "drop") {
            setDropping(false);
            const first = event.payload.paths[0];
            if (first) void dropHandler.current(first);
          }
        });
        if (alive) cleanup = un;
        else un();
      } catch {
        // Not running inside Tauri (the browser harness) — no file drops.
      }
    })();
    return () => {
      alive = false;
      cleanup?.();
    };
  }, []);

  /** From a local track to its artist's radio view — the sections meet. */
  const alikeFromLocal = useCallback(
    (artistName: string) => {
      setSection("radio");
      void openArtist(artistName);
    },
    [openArtist],
  );

  const openCountry = useCallback(
    async (country: Country) => {
      setQuery("");
      setNavBusy(true);
      setSort("listeners");
      try {
        const [hits, kin] = await Promise.all([
          api.byCountry(country.code),
          api.countryGenres(country.code),
        ]);
        setFetched(collapseVariants(hits));
        setChildren([]);
        setOnward(kin);
        setSelected(0);
        go({ kind: "country", code: country.code, name: country.name });
        setError(null);
      } catch (e) {
        setError(String(e));
      } finally {
        setNavBusy(false);
      }
    },
    [go],
  );

  const openDecade = useCallback(
    async (decade: string) => {
      setQuery("");
      setNavBusy(true);
      setSort("listeners");
      try {
        const hits = await api.byDecade(decade);
        setFetched(collapseVariants(hits));
        setChildren([]);
        setOnward([]);
        setSelected(0);
        go({ kind: "decade", decade });
        setError(null);
      } catch (e) {
        setError(String(e));
      } finally {
        setNavBusy(false);
      }
    },
    [go],
  );

  const openFormat = useCallback(
    async (format: string) => {
      setQuery("");
      setNavBusy(true);
      setSort("listeners");
      try {
        const hits = await api.byFormat(format);
        setFetched(collapseVariants(hits));
        setChildren([]);
        setOnward([]);
        setSelected(0);
        go({ kind: "format", format });
        setError(null);
      } catch (e) {
        setError(String(e));
      } finally {
        setNavBusy(false);
      }
    },
    [go],
  );

  const playStation = useCallback(async (station: Station) => {
    try {
      await api.play(station.id);
      setPlayed((h) =>
        h[h.length - 1]?.id === station.id ? h : [...h.slice(-24), station],
      );
      setError(null);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const surprise = useCallback(async () => {
    try {
      const station = await api.surprise();
      if (station) await playStation(station);
    } catch (e) {
      setError(String(e));
    }
  }, [playStation]);

  /** Next means the queue when there is one, and a discovery when there isn't. */
  const next = useCallback(async () => {
    const [head, ...rest] = queue;
    if (head) {
      setQueue(rest);
      await playStation(head);
    } else {
      await surprise();
    }
  }, [queue, playStation, surprise]);

  const toggleSaved = useCallback(async (station: Station) => {
    try {
      const nowSaved = await api.toggleFavourite(station.id);
      setSaved((prev) => {
        const copy = new Set(prev);
        if (nowSaved) copy.add(station.id);
        else copy.delete(station.id);
        return copy;
      });
      setSavedStations(await api.favourites());
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const enqueue = useCallback((station: Station) => {
    setQueue((q) => (q.some((s) => s.id === station.id) ? q : [...q, station]));
  }, []);

  const previous = useCallback(async () => {
    const prior = played[played.length - 2];
    if (!prior) return;
    setPlayed((h) => h.slice(0, -1));
    await api.play(prior.id).catch((e) => setError(String(e)));
  }, [played]);

  /** Hold or release the playing file. Stop is a different verb — it ends the
   *  sitting and forgets the playlist, which is not what a pause button
   *  showing a pause icon promises. */
  const togglePause = useCallback(async () => {
    try {
      await api.setPaused(player.status !== "paused");
    } catch (e) {
      setError(String(e));
    }
  }, [player.status]);

  const toggle = useCallback(async () => {
    if (player.status === "playing" || player.status === "connecting") {
      await api.stop();
    } else {
      const station = results[selected] ?? popular[0];
      if (station) await playStation(station);
    }
  }, [player.status, results, selected, popular, playStation]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const el = document.activeElement as HTMLElement | null;
      // The other sections own their keys entirely: these shortcuts drive
      // the RADIO result list, which is not even on screen there. Leaving
      // them live meant Enter on a Music button also dispatched whatever
      // radio row the last search left selected — a station the user never
      // chose, counted into their taste profile. Ctrl+K stays global.
      if (section !== "radio") {
        if (e.key.toLowerCase() === "k" && e.ctrlKey) {
          e.preventDefault();
          paletteReturn.current = el;
          setPaletteOpen(true);
        }
        return;
      }
      const inSearch = el === searchRef.current;
      const navKey = ["ArrowDown", "ArrowUp", "Enter", "Escape"].includes(e.key);
      if (inSearch && !navKey) return;
      // Any other focused control owns its own keys. Row selection used to
      // swallow ArrowUp/Down everywhere, which left the volume slider and all
      // three Tune sliders keyboard-dead — a range input is arrow-operable by
      // spec, and preventDefault here was overriding that.
      const inControl =
        !!el &&
        (["INPUT", "SELECT", "TEXTAREA"].includes(el.tagName) ||
          el.isContentEditable);
      if (inControl && !inSearch && e.key !== "Escape") return;

      if (e.key.toLowerCase() === "k" && e.ctrlKey) {
        e.preventDefault();
        paletteReturn.current = el;
        setPaletteOpen(true);
      } else if (e.key === "/") {
        e.preventDefault();
        searchRef.current?.focus();
        searchRef.current?.select();
      } else if (e.key === "Escape") {
        if (query) setQuery("");
        else searchRef.current?.blur();
      } else if (e.key === "ArrowDown") {
        e.preventDefault();
        setSelected((i) => Math.min(i + 1, results.length - 1));
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        setSelected((i) => Math.max(i - 1, 0));
      } else if (e.key === "Home" && results.length > 0) {
        e.preventDefault();
        setSelected(0);
      } else if (e.key === "End" && results.length > 0) {
        e.preventDefault();
        setSelected(results.length - 1);
      } else if (e.key === "Enter" && !inSearch) {
        const station = results[selected];
        if (station) void playStation(station);
      } else if (e.key === "Enter" && inSearch) {
        searchRef.current?.blur();
      } else if (e.key === " " && document.activeElement === document.body) {
        e.preventDefault();
        void toggle();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [query, results, selected, playStation, toggle, section]);

  useEffect(() => {
    listRef.current
      ?.querySelector<HTMLElement>(`[data-index="${selected}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [selected]);

  const emptyLibrary = stats !== null && stats.stations === 0;
  // Genres are stored folded to lower case so that matching works; casing is
  // applied on the way out. Country names arrive already cased by the source.
  const title =
    view.kind === "genre"
      ? titleCase(view.name)
      : view.kind === "country"
        ? view.name
        : view.kind === "decade"
        ? `${view.decade}s`
        : view.kind === "format"
          ? titleCase(view.format)
        : view.kind === "search"
          ? titleCase(view.query)
          : view.kind === "artist"
            ? // What MusicBrainz matched, once known — the typed spelling is
              // often not the artist's own.
              (artist?.artist ?? view.name)
          : "Home";
  const isCollection = view.kind !== "home";

  // Spotify scales a header title down as it gets longer rather than wrapping.
  const titleSize = useMemo(() => {
    const n = title.length;
    if (n <= 10) return 76;
    if (n <= 18) return 58;
    if (n <= 30) return 42;
    return 32;
  }, [title]);

  // Built from what the app already knows rather than a hand-kept list, so a
  // genre that exists is reachable here the moment it exists.
  const commands = useMemo<Command[]>(() => {
    const acts: Command[] = [
      {
        id: "act-play",
        label: player.filePath
          ? player.status === "paused"
            ? "Resume"
            : "Pause"
          : player.status === "playing" || player.status === "connecting"
            ? "Stop playback"
            : "Play",
        group: "Actions",
        hint: "Space",
        run: () => void (player.filePath ? togglePause() : toggle()),
      },
      {
        id: "act-surprise",
        label: "Surprise me",
        group: "Actions",
        run: () => void surprise(),
      },
      {
        id: "act-home",
        label: "Go home",
        group: "Actions",
        run: () => {
          setQuery("");
          go({ kind: "home" });
        },
      },
      {
        id: "act-saved",
        label: "Show saved stations",
        group: "Actions",
        hint: savedStations.length ? `${savedStations.length}` : undefined,
        run: () => setFacet("saved"),
      },
      {
        id: "act-panel",
        label: showPanel ? "Hide now-playing panel" : "Show now-playing panel",
        group: "Actions",
        run: () => setPanelPref(!showPanel),
      },
    ];
    if (player.artist) {
      acts.splice(2, 0, {
        id: "act-similar",
        label: `Stations like ${player.artist}`,
        group: "Actions",
        run: () => void openArtist(player.artist!),
      });
    }
    return [
      ...acts,
      ...genres.slice(0, 300).map((g) => ({
        id: `genre-${g.name}`,
        label: titleCase(g.name),
        group: "Genres",
        hint: g.stations.toLocaleString(),
        run: () => void openGenre(g.name),
      })),
      ...countries.map((c) => ({
        id: `country-${c.code}`,
        label: c.name,
        group: "Countries",
        hint: c.stations.toLocaleString(),
        run: () => void openCountry(c),
      })),
    ];
  }, [
    player.status,
    player.artist,
    player.filePath,
    genres,
    countries,
    savedStations.length,
    showPanel,
    toggle,
    togglePause,
    surprise,
    go,
    openGenre,
    openCountry,
    openArtist,
  ]);

  const closePalette = useCallback(() => {
    setPaletteOpen(false);
    // Hand focus back where it came from; the palette stole it on open.
    // Opened from the page body there is nowhere to return to, and calling
    // focus() on <body> silently does nothing — leaving focus stranded, which
    // is the same fault the Tune popover had. Fall back to the main region,
    // made focusable for exactly this.
    const back = paletteReturn.current;
    if (back && back !== document.body && document.contains(back)) {
      back.focus();
      return;
    }
    const main = mainRef.current;
    if (main) {
      main.tabIndex = -1;
      main.focus();
    }
  }, []);

  return (
    <div
      className="app"
      data-panel={showPanel}
      data-library={section === "radio"}
    >
      {paletteOpen && (
        <CommandPalette commands={commands} onClose={closePalette} />
      )}
      {dropping && (
        <div className="drop-scrim" aria-hidden="true">
          <div className="drop-card">
            <div className="drop-title">Drop a song</div>
            <div className="drop-body">
              Pulse reads its tags and finds music like it
            </div>
          </div>
        </div>
      )}
      <nav className="nav-panel">
        {/* Home and Search sit above the sections because they are not part
            of either one: home is the whole library in one page, and search
            reaches all of it. The sections below are for going somewhere
            specific once the front page is not what you want. */}
        <button
          className="nav-item"
          aria-current={section === "home"}
          onClick={() => setSection("home")}
        >
          <HomeIcon />
          <span>Home</span>
        </button>
        <button
          className="nav-item"
          onClick={() => {
            setSection("radio");
            searchRef.current?.focus();
          }}
        >
          <SearchIcon />
          <span>Search</span>
        </button>
        <div className="nav-rule" aria-hidden="true" />
        <div className="section-switch" role="tablist" aria-label="Sections">
          <button
            className="nav-item"
            role="tab"
            aria-selected={section === "radio"}
            aria-current={section === "radio"}
            onClick={() => setSection("radio")}
          >
            <PulseMark size={15} />
            <span>Radio</span>
          </button>
          <button
            className="nav-item"
            role="tab"
            aria-selected={section === "music"}
            aria-current={section === "music"}
            onClick={() => setSection("music")}
          >
            <NoteIcon />
            <span>Music</span>
          </button>
        </div>
      </nav>

      {section === "radio" && (
      <aside className="library-panel">
        {section === "radio" && (<>
        <div className="library-head">
          <LibraryIcon />
          <span>Your library</span>
        </div>
        <div className="chips">
          <button
            className="chip"
            aria-pressed={facet === "genres"}
            onClick={() => setFacet("genres")}
          >
            Genres
          </button>
          <button
            className="chip"
            aria-pressed={facet === "countries"}
            onClick={() => setFacet("countries")}
          >
            Countries
          </button>
          <button
            className="chip"
            aria-pressed={facet === "decades"}
            onClick={() => setFacet("decades")}
          >
            Decades
          </button>
          <button
            className="chip"
            aria-pressed={facet === "talk"}
            onClick={() => setFacet("talk")}
          >
            News & Talk
          </button>
          <button
            className="chip"
            aria-pressed={facet === "saved"}
            onClick={() => setFacet("saved")}
          >
            Saved
          </button>
        </div>
        <div className="library-list">
          {facet === "saved" ? (
            savedStations.length === 0 ? (
              <p className="lib-empty">
                Nothing saved yet. Press the heart on a station and it lands
                here.
              </p>
            ) : (
              savedStations.map((s) => (
                <button
                  key={s.id}
                  className="lib-row"
                  aria-current={player.stationId === s.id}
                  onClick={() => void playStation(s)}
                >
                  <StationArt station={s} size={40} />
                  <span className="lib-text">
                    <span className="lib-name">{s.name}</span>
                    <span className="lib-sub num">
                      Station · {s.countryCode ?? "--"}
                    </span>
                  </span>
                </button>
              ))
            )
          ) : facet === "talk" ? (
            formatsList.map((f) => (
              <button
                key={f.name}
                className="lib-row"
                aria-current={
                  view.kind === "format" && view.format === f.name
                }
                onClick={() => void openFormat(f.name)}
              >
                <GenreTile name={f.name} size={40} />
                <span className="lib-text">
                  <span className="lib-name">{titleCase(f.name)}</span>
                  <span className="lib-sub num">
                    Format · {f.stations.toLocaleString()} stations
                  </span>
                </span>
              </button>
            ))
          ) : facet === "decades" ? (
            decadesList.map((d) => (
              <button
                key={d.name}
                className="lib-row"
                aria-current={
                  view.kind === "decade" && view.decade === d.name
                }
                onClick={() => void openDecade(d.name)}
              >
                <GenreTile name={`${d.name}s`} size={40} />
                <span className="lib-text">
                  <span className="lib-name num">{d.name}s</span>
                  <span className="lib-sub num">
                    Decade · {d.stations.toLocaleString()} stations
                  </span>
                </span>
              </button>
            ))
          ) : facet === "genres" ? (
            genres.map((g) => (
                <div key={g.name}>
                  <button
                    className="lib-row"
                    aria-current={view.kind === "genre" && view.name === g.name}
                    onClick={() => void openGenre(g.name)}
                  >
                    <GenreTile name={g.name} size={40} />
                    <span className="lib-text">
                      <span className="lib-name">{titleCase(g.name)}</span>
                      <span className="lib-sub num">
                        Genre · {g.stations.toLocaleString()} stations
                      </span>
                    </span>
                  </button>
                  {view.kind === "genre" &&
                    view.name === g.name &&
                    children.map((c) => (
                      <button
                        key={c.name}
                        className="lib-row child"
                        onClick={() => void openGenre(c.name)}
                      >
                        <GenreTile name={c.name} size={28} />
                        <span className="lib-text">
                          <span className="lib-name">{titleCase(c.name)}</span>
                          <span className="lib-sub num">
                            {c.stations.toLocaleString()} stations
                          </span>
                        </span>
                      </button>
                    ))}
                </div>
              ))
          ) : (
            countries.map((c) => (
                <button
                  key={c.code}
                  className="lib-row"
                  aria-current={view.kind === "country" && view.code === c.code}
                  onClick={() => void openCountry(c)}
                >
                  <GenreTile name={c.name} size={40} />
                  <span className="lib-text">
                    <span className="lib-name">{c.name}</span>
                    <span className="lib-sub num">
                      {c.code} · {c.stations.toLocaleString()} stations
                    </span>
                  </span>
                </button>
            ))
          )}
        </div>
        </>)}
      </aside>
      )}

      <main className="content" ref={mainRef}>
        {navBusy && <div className="busy-line" aria-hidden="true" />}
        {section === "radio" && (<>
        <header className="topbar" data-scrolled={scrolled}>
          <div className="topbar-nav">
            <button
              className="round-btn"
              disabled={cursor === 0}
              aria-label="Back"
              onClick={() => {
                setCursor((c) => Math.max(0, c - 1));
                setCoverSrc(null);
              }}
            >
              <BackIcon />
            </button>
            <button
              className="round-btn"
              disabled={cursor >= history.length - 1}
              aria-label="Forward"
              onClick={() => {
                setCursor((c) => Math.min(history.length - 1, c + 1));
                setCoverSrc(null);
              }}
            >
              <ForwardIcon />
            </button>
          </div>

          {/* Once the hero scrolls away the header takes over as the title,
              with the play control, so the page never loses its identity. */}
          <div className="topbar-title" data-show={scrolled && isCollection}>
            <button
              className="play-small"
              aria-label={`Play ${title}`}
              onClick={() => results[0] && void playStation(results[0])}
            >
              <PlayIcon size={13} />
            </button>
            <span>{title}</span>
          </div>

          <div className="search" data-dim={scrolled && isCollection}>
            <SearchIcon size={15} />
            <input
              ref={searchRef}
              value={query}
              placeholder="What do you want to listen to?"
              aria-label="Search stations, genres, countries"
              onChange={(e) => setQuery(e.target.value)}
            />
            <span className="kbd">/</span>
          </div>

          <div className="brand">
            <PulseMark size={16} />
            <span>Pulse</span>
          </div>
        </header>

        <div
          className="scroll view-enter"
          /* Keyed on the view so each destination replays the entrance: a
             genre page arriving is the same kind of event as a section
             switch, and reads wrong if only one of them moves. */
          key={`${view.kind}:${"name" in view ? view.name : ""}`}
          ref={listRef}
          onScroll={(e) => setScrolled(e.currentTarget.scrollTop > 180)}
        >
          {/* The wash is the page's own colour, taken from its cover. */}
          <div
            className="wash"
            style={{
              background: `linear-gradient(180deg, ${
                wash ?? "var(--raised)"
              } 0%, transparent 100%)`,
            }}
            aria-hidden
          />

          {error && <div className="error-bar">{error}</div>}

          {emptyLibrary ? (
            <div className="empty">
              <div className="empty-title">The library is empty</div>
              <div className="empty-body">
                Run <span className="mono">pulse ingest</span> to pull the
                station directory, then{" "}
                <span className="mono">pulse taxonomy</span> to map genres onto
                it.
              </div>
            </div>
          ) : view.kind === "home" ? (
            <>
              {/* Home leads with content, not with a masthead. The greeting
                  is a label above the shelves, and "Surprise me" is the only
                  control — a big accent circle beside it fired exactly the
                  same action, and spent the accent on something that is not
                  live. */}
              <div className="home-head">
                <div className="hero-text">
                  <h1 className="hero-title" style={{ fontSize: 32 }}>
                    {greeting(new Date().getHours())}
                  </h1>
                  <div className="hero-meta">
                    {stats && (
                      <span className="num">
                        {stats.stations.toLocaleString()} stations ·{" "}
                        {stats.classified.toLocaleString()} with genres ·{" "}
                        {stats.countries} countries
                      </span>
                    )}
                  </div>
                </div>
                <button className="ghost-btn" onClick={() => void surprise()}>
                  <SurpriseIcon />
                  <span>Surprise me</span>
                </button>
              </div>
              <ForYouShelf
                recommendations={forYou}
                taste={taste}
                sliders={sliders}
                onSliders={setSliders}
                playingId={player.stationId}
                onPlay={(rec) =>
                  void playStation(recommendationAsStation(rec))
                }
              />
              <Shelf
                title="Most listened"
                stations={popular}
                playingId={player.stationId}
                onPlay={(s) => void playStation(s)}
                onShowAll={() => setQuery("radio")}
              />
              <Shelf
                title="Hidden gems"
                stations={gems}
                playingId={player.stationId}
                onPlay={(s) => void playStation(s)}
              />
              {world && (
                <Shelf
                  title={`Radio from ${world.country.name}`}
                  stations={world.stations}
                  playingId={player.stationId}
                  onPlay={(s) => void playStation(s)}
                  onShowAll={() => void openCountry(world.country)}
                />
              )}
              {played.length > 0 && (
                <Shelf
                  title="Recently played"
                  stations={[...played].reverse().slice(0, 12)}
                  playingId={player.stationId}
                  onPlay={(s) => void playStation(s)}
                />
              )}
              <BrowseGrid
                genres={genres.slice(0, 24)}
                onOpen={(name) => void openGenre(name)}
              />
            </>
          ) : (
            <>
              <div className="hero">
                <div className="hero-art">
                  <GenreCover
                    stations={results}
                    size={192}
                    // Keep the first cover that resolved; later tiles must not
                    // overwrite a colour the page has already settled on.
                    onSrc={(src) => src && setCoverSrc((prev) => prev ?? src)}
                  />
                </div>
                <div className="hero-text">
                  <div className="hero-kind">
                    {view.kind === "genre"
                      ? "Genre"
                      : view.kind === "country"
                        ? "Country"
                        : view.kind === "decade"
                          ? "Decade"
                          : view.kind === "format"
                            ? "Station format"
                            : view.kind === "artist"
                              ? "Stations that play music like"
                              : "Search"}
                  </div>
                  <h1 className="hero-title" style={{ fontSize: titleSize }}>
                    {title}
                  </h1>
                  <div className="hero-meta">
                    {view.kind === "artist" && artistBusy ? (
                      "Looking them up…"
                    ) : (
                      <>
                        <span className="num">{results.length}</span> stations
                        {view.kind === "genre" && children.length > 0 && (
                          <>
                            {" · "}
                            <span className="num">{children.length}</span>{" "}
                            subgenres
                          </>
                        )}
                        {view.kind === "artist" && artist?.country && (
                          <>{` · ${artist.country}`}</>
                        )}
                      </>
                    )}
                  </div>
                  {/* The sound Pulse matched on, stated rather than implied —
                      it is the whole argument for the list below. */}
                  {view.kind === "artist" && artist && (
                    <ul className="vector">
                      {artist.vector.map((v) => (
                        <li key={v.genre}>
                          <span className="vector-genre">
                            {titleCase(v.genre)}
                          </span>
                          <span className="vector-bar" aria-hidden="true">
                            <i style={{ width: `${v.stations}%` }} />
                          </span>
                          <span className="vector-num num">{v.stations}%</span>
                        </li>
                      ))}
                    </ul>
                  )}
                  {/* The song that brought us here, and the way to hear it. */}
                  {view.kind === "artist" && droppedFile && (
                    <div className="from-file">
                      <span className="from-file-name">
                        {droppedFile.title ?? droppedFile.path}
                      </span>
                      <button
                        className="ghost-btn"
                        onClick={() => void api.playLocalFile(droppedFile.path)}
                      >
                        <PlayIcon size={12} />
                        <span>Play this file</span>
                      </button>
                    </div>
                  )}
                </div>
              </div>

              <div className="hero-actions">
                <button
                  className="play-big"
                  disabled={results.length === 0}
                  onClick={() => results[0] && void playStation(results[0])}
                  aria-label="Play the best match"
                >
                  <PlayIcon size={17} />
                </button>
                <button className="ghost-btn" onClick={() => void surprise()}>
                  <SurpriseIcon />
                  <span>Surprise me</span>
                </button>
              </div>

              {/* A path from what they play to what they are looking at —
                  the taxonomy graph doing something for the listener rather
                  than sitting behind a CLI command. */}
              {view.kind === "genre" && route.length > 1 && (
                <nav className="route" aria-label="How this connects to what you play">
                  <span className="route-label">From what you play</span>
                  <ol>
                    {route.map((step, i) => (
                      <li key={step.genre}>
                        {i > 0 && (
                          <span className="route-arrow" aria-hidden="true">
                            →
                          </span>
                        )}
                        {/* Some links in the graph carry no stations at all
                            ("electro urban" joins house to gospel). They are
                            real parts of the path, so they stay visible, but
                            they are not somewhere to go. */}
                        {step.stations > 0 ? (
                          <button
                            className="route-step"
                            aria-current={i === route.length - 1}
                            onClick={() => void openGenre(step.genre)}
                          >
                            {titleCase(step.genre)}
                          </button>
                        ) : (
                          <span
                            className="route-step is-empty"
                            title="No stations here — a connecting genre"
                          >
                            {titleCase(step.genre)}
                          </span>
                        )}
                      </li>
                    ))}
                  </ol>
                </nav>
              )}

              {/* Kin by vector overlap; each chip is another artist view. */}
              {view.kind === "artist" &&
                artist &&
                artist.similarArtists.length > 0 && (
                  <div className="chip-row">
                    <span className="chip-row-label">Same sound</span>
                    {artist.similarArtists.map((kin) => (
                      <button
                        key={kin.name}
                        className="chip"
                        onClick={() => void openArtist(kin.name)}
                      >
                        {kin.name}
                        <span className="chip-count num">
                          {kin.similarity}%
                        </span>
                      </button>
                    ))}
                  </div>
                )}

              {view.kind === "artist" && artist && artist.songs.length > 0 && (
                <section className="songs">
                  <h2 className="songs-title">Songs by them, heard on air</h2>
                  <ul>
                    {artist.songs.map((song) => (
                      <li key={`${song.artist}-${song.track}`}>
                        <button
                          className="song-artist"
                          onClick={() => void openArtist(song.artist)}
                        >
                          {song.artist}
                        </button>
                        <span className="song-track">{song.track}</span>
                        <span className="song-heard num">
                          {song.stations} station
                          {song.stations === 1 ? "" : "s"}
                        </span>
                      </li>
                    ))}
                  </ul>
                </section>
              )}

              <ChipRow
                label={
                  view.kind === "country" ? "What they broadcast" : "Related"
                }
                genres={onward}
                onOpen={(name) => void openGenre(name)}
              />

              {view.kind === "artist" && artistBusy ? (
                <div className="empty" aria-live="polite">
                  <div className="empty-title">Looking up {view.name}</div>
                  <div className="empty-body">
                    Pulse asks MusicBrainz what this artist sounds like, then
                    finds stations covering that sound. First time for an
                    artist takes a moment; after that it is instant.
                  </div>
                </div>
              ) : view.kind === "artist" && artistMiss ? (
                <div className="empty">
                  <div className="empty-title">
                    No confident match for “{artistMiss}”
                  </div>
                  <div className="empty-body">
                    MusicBrainz has nothing it is sure enough about to build a
                    sound from, so Pulse would rather say so than guess. Check
                    the spelling, or try the artist’s full name.
                  </div>
                </div>
              ) : results.length === 0 ? (
                <div className="empty">
                  <div className="empty-title">Nothing matched</div>
                  <div className="empty-body">
                    Try a broader genre, or a country. Genre names search the
                    whole taxonomy, so “metal” finds atmospheric black metal
                    too.
                  </div>
                  <ChipRow
                    label="Close to what you typed"
                    genres={suggested}
                    onOpen={(name) => void openGenre(name)}
                  />
                </div>
              ) : (
                // A grid, not a plain table: arrow keys move a selection, and
                // that state has to exist for a screen reader too, not only
                // as a highlight.
                <table className="tracks" role="grid">
                  <thead>
                    <tr>
                      <SortTh k="relevance" className="col-index" {...sortProps}>
                        #
                      </SortTh>
                      <SortTh k="name" {...sortProps}>
                        Station
                      </SortTh>
                      <th className="col-why">Why it matched</th>
                      <th className="col-actions" />
                      <SortTh k="listeners" className="col-listeners" {...sortProps}>
                        Listeners
                      </SortTh>
                      <SortTh k="quality" className="col-quality" {...sortProps}>
                        Quality
                      </SortTh>
                      <SortTh k="country" className="col-country" {...sortProps}>
                        Country
                      </SortTh>
                    </tr>
                  </thead>
                  <tbody>
                    {results.map((station, i) => {
                      const playing = player.stationId === station.id;
                      return (
                        <tr
                          key={station.id}
                          data-index={i}
                          data-selected={i === selected}
                          aria-selected={i === selected}
                          data-playing={playing}
                          onClick={() => setSelected(i)}
                          onDoubleClick={() => void playStation(station)}
                        >
                          <td className="col-index">
                            <span className="index-num num">{i + 1}</span>
                            <button
                              className="index-play"
                              aria-label={`Play ${station.name}`}
                              onClick={(e) => {
                                e.stopPropagation();
                                void playStation(station);
                              }}
                            >
                              <PlayIcon size={12} />
                            </button>
                          </td>
                          <td>
                            <div className="track-cell">
                              <StationArt station={station} size={40} />
                              <div className="track-text">
                                <div className="track-name">
                                  {stationName(station.name)}
                                  {/* Marked, not hidden — a health check can
                                      be wrong, and the user asked for this. */}
                                  {station.unreachable && (
                                    <span className="dead" title="Pulse could not reach this stream">
                                      unreachable
                                    </span>
                                  )}
                                </div>
                                <div className="track-sub">
                                  {station.tags
                                    .slice(0, 3)
                                    .map(titleCase)
                                    .join(" · ") || "no tags"}
                                </div>
                              </div>
                            </div>
                          </td>
                          <td className="col-why">{matchReason(station)}</td>
                          <td className="col-actions">
                            <button
                              className="row-act heart"
                              data-on={saved.has(station.id)}
                              aria-label={
                                saved.has(station.id)
                                  ? `Remove ${station.name} from saved`
                                  : `Save ${station.name}`
                              }
                              onClick={(e) => {
                                e.stopPropagation();
                                void toggleSaved(station);
                              }}
                            >
                              <HeartIcon
                                size={14}
                                filled={saved.has(station.id)}
                              />
                            </button>
                            <button
                              className="row-act"
                              aria-label={`Add ${station.name} to queue`}
                              onClick={(e) => {
                                e.stopPropagation();
                                enqueue(station);
                              }}
                            >
                              <AddIcon />
                            </button>
                          </td>
                          <td className="col-listeners num">
                            {station.clicks > 0
                              ? station.clicks.toLocaleString()
                              : "—"}
                          </td>
                          <td className="col-quality num">
                            {station.bitrate ? `${station.bitrate} kbps` : "—"}
                            {station.codec ? ` · ${station.codec}` : ""}
                          </td>
                          <td className="col-country num">
                            {station.countryCode ?? "--"}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              )}
            </>
          )}
        </div>
        </>)}
        {section === "home" && (
          <div className="scroll section-scroll view-enter" key="home">
            <div className="home-head">
              <div className="hero-text">
                <h1 className="hero-title" style={{ fontSize: 32 }}>
                  {greeting(new Date().getHours())}
                </h1>
                <div className="hero-meta">
                  {homeTracks.length > 0 && (
                    <span>Your music, and where it points</span>
                  )}
                </div>
              </div>
            </div>
            {homeTracks.length > 0 && (
              <section className="shelf">
                <h2 className="shelf-title">Recently added</h2>
                <div
                  className="folder-grid home-folder-grid"
                  ref={libraryShelfRef}
                  style={{ "--fit": libraryFit } as React.CSSProperties}
                >
                  {homeTracks.slice(0, libraryFit).map((track) => (
                    <TrackCard
                      key={track.id}
                      track={track}
                      playing={player.filePath === track.path}
                      queue={homeTracks.map((t) => t.path)}
                      onAlike={alikeFromLocal}
                    />
                  ))}
                </div>
              </section>
            )}
            {homeFolders.length > 0 && (
              <section className="shelf">
                <h2 className="shelf-title">Your playlists</h2>
                <div
                  className="folder-grid home-folder-grid"
                  style={{ "--fit": libraryFit } as React.CSSProperties}
                >
                  {homeFolders.slice(0, libraryFit).map((folder) => (
                    <FolderCard
                      key={folder.name}
                      folder={folder}
                      onOpen={() => {
                        setMusicJump((j) => ({
                          folder: folder.name,
                          key: (j?.key ?? 0) + 1,
                        }));
                        setSection("music");
                      }}
                    />
                  ))}
                </div>
              </section>
            )}
            {/* What the library points at: artists he does not hold whose
                sound is where his collection already lives, and real songs
                by them heard on air. Identification, never estimation — and
                following one lands in Radio, because that is where artists
                live; Home only ever starts the journey. */}
            {homeDiscovery && (
              <section className="shelf">
                <h2 className="shelf-title">More like your music</h2>
                <div className="chip-row">
                  {homeDiscovery.artists.map((a) => (
                    <button
                      key={a.name}
                      className="chip"
                      onClick={() => alikeFromLocal(a.name)}
                      title={a.because.join(", ")}
                    >
                      {a.name}
                    </button>
                  ))}
                </div>
                {homeDiscovery.songs.length > 0 && (
                  <ul className="songs-list">
                    {homeDiscovery.songs.slice(0, 6).map((song) => (
                      <li key={`${song.artist}-${song.track}`}>
                        <button
                          className="song-artist"
                          onClick={() => alikeFromLocal(song.artist)}
                        >
                          {song.artist}
                        </button>
                        <span className="song-track">{song.track}</span>
                        <span className="song-heard num">
                          {song.stations} station
                          {song.stations === 1 ? "" : "s"}
                        </span>
                      </li>
                    ))}
                  </ul>
                )}
              </section>
            )}
            {homeTracks.length === 0 && homeFolders.length === 0 && (
              <div className="empty">
                <div className="empty-title">No music yet</div>
                <div className="empty-body">
                  Add a folder in Music, or explore the Radio.
                </div>
              </div>
            )}
          </div>
        )}
        {section === "music" && (
          <div className="scroll section-scroll view-enter" key="music">
            <MusicSection
              key={musicJump?.key ?? 0}
              initialFolder={musicJump?.folder ?? null}
              player={player}
              onAlike={alikeFromLocal}
            />
          </div>
        )}
      </main>

      {showPanel && (
        <aside className="np-panel">
          <div className="np-head">
            <span>Now playing</span>
            <button
              className="icon-btn"
              aria-label="Close panel"
              onClick={() => setPanelPref(false)}
            >
              <PanelIcon />
            </button>
          </div>
          {player.stationId ? (
            <>
              <div className="np-art">
                <StationArt
                  station={{
                    id: player.stationId,
                    name: player.stationName ?? "",
                  }}
                  size={252}
                  radius={8}
                  eager
                />
              </div>
              <div className="np-station">{player.stationName}</div>
              <div className="np-track">
                {player.artist ? (
                  <>
                    <button
                      className="np-artist"
                      onClick={() => void openArtist(player.artist!)}
                      title={`Artists like ${player.artist}`}
                    >
                      {player.artist}
                    </button>
                    {player.track ? ` — ${player.track}` : ""}
                  </>
                ) : (
                  (player.title ?? "No track announced")
                )}
              </div>
              <ChipRow
                label="Sounds like"
                genres={(
                  played.find((s) => s.id === player.stationId)?.tags ?? []
                )
                  .slice(0, 4)
                  .map((t) => ({ name: t, stations: 0 }))}
                onOpen={(name) => void openGenre(name)}
              />
              {/* The product's whole argument, put where someone is already
                  listening: not the tags the owner typed once, but the music
                  Pulse has heard come out of the stream. */}
              {profile && profile.identified > 0 && (
                <section className="np-card">
                  <h3>What it actually plays</h3>
                  <ul className="vector compact">
                    {profile.observed.map((o) => (
                      <li
                        key={o.genre}
                        title={`${o.plays} identified ${o.plays === 1 ? "play" : "plays"}`}
                      >
                        <span className="vector-genre">
                          {titleCase(o.genre)}
                        </span>
                        <span className="vector-num num">{o.share}%</span>
                        <span className="vector-bar" aria-hidden="true">
                          <i style={{ width: `${o.share}%` }} />
                        </span>
                      </li>
                    ))}
                  </ul>
                  {/* The claims, right under the evidence — agreement and
                      contradiction both visible at a glance. */}
                  {profile.claimed.length > 0 && (
                    <p className="np-claims">
                      Says it plays: {profile.claimed.map(titleCase).join(", ")}
                    </p>
                  )}
                  {profile.artists.length > 0 && (
                    <p className="np-artists">
                      Heard here: {profile.artists.slice(0, 4).join(", ")}
                    </p>
                  )}
                  {/* Say how thin the evidence is rather than implying a
                      confident portrait built from two songs. */}
                  <p className="np-basis">
                    From <span className="num">{profile.identified}</span>{" "}
                    identified {profile.identified === 1 ? "play" : "plays"} of{" "}
                    <span className="num">{profile.plays}</span> heard
                  </p>
                </section>
              )}

              <section className="np-card">
                <h3>About this stream</h3>
                <dl className="np-facts">
                  <div>
                    <dt>Status</dt>
                    <dd>{statusLabel(player)}</dd>
                  </div>
                  <div>
                    <dt>Quality</dt>
                    <dd className="num">
                      {player.bitrate ? `${player.bitrate} kbps` : "unknown"}
                    </dd>
                  </div>
                  <div>
                    <dt>Codec</dt>
                    <dd>{player.codec ?? "unknown"}</dd>
                  </div>
                  <div>
                    <dt>Country</dt>
                    <dd className="num">{player.countryCode ?? "--"}</dd>
                  </div>
                  <div>
                    <dt>Listening</dt>
                    <dd className="num">{formatElapsed(player.elapsedSecs)}</dd>
                  </div>
                </dl>
              </section>
              {played.length > 1 && (
                <section className="np-card">
                  <h3>Played before this</h3>
                  <ul className="np-queue">
                    {[...played]
                      .slice(0, -1)
                      .reverse()
                      .slice(0, 4)
                      .map((s) => (
                        <li key={s.id}>
                          <button onClick={() => void playStation(s)}>
                            <StationArt station={s} size={32} />
                            <span>{s.name}</span>
                          </button>
                        </li>
                      ))}
                  </ul>
                </section>
              )}
            </>
          ) : player.filePath ? (
            <>
              <div className="np-art">
                {fileArt ? (
                  <img className="art" src={fileArt} alt="" />
                ) : (
                  <GenreTile
                    name={player.artist ?? player.title ?? "track"}
                    size={252}
                    radius={8}
                  />
                )}
              </div>
              <div className="np-station">
                {player.track ?? player.title ?? "Local file"}
              </div>
              <div className="np-track">
                {player.artist ?? "Unknown artist"}
              </div>

              {/* What MusicBrainz already told us about this artist — cache
                  only, so an artist Pulse has never met simply shows no card
                  rather than costing a lookup mid-song. */}
              {localVector && localVector.length > 0 && (
                <section className="np-card">
                  <h3>The sound of {player.artist}</h3>
                  <ul className="vector compact">
                    {localVector.map((v) => (
                      <li key={v.genre}>
                        <span className="vector-genre">
                          {titleCase(v.genre)}
                        </span>
                        <span className="vector-num num">{v.stations}%</span>
                        <span className="vector-bar" aria-hidden="true">
                          <i style={{ width: `${v.stations}%` }} />
                        </span>
                      </li>
                    ))}
                  </ul>
                  {player.artist && (
                    <button
                      className="np-alike"
                      onClick={() => alikeFromLocal(player.artist!)}
                    >
                      Radio like {player.artist}
                    </button>
                  )}
                </section>
              )}

              <section className="np-card">
                <h3>About this file</h3>
                <dl className="np-facts">
                  <div>
                    <dt>Artist</dt>
                    <dd>{player.artist ?? "unknown"}</dd>
                  </div>
                  <div>
                    <dt>Length</dt>
                    <dd className="num">
                      {player.durationSecs
                        ? formatElapsed(Math.round(player.durationSecs))
                        : "unknown"}
                    </dd>
                  </div>
                  <div>
                    <dt>File</dt>
                    <dd className="np-path" title={player.filePath}>
                      {player.filePath.split(/[\\/]/).pop()}
                    </dd>
                  </div>
                </dl>
              </section>
            </>
          ) : (
            <div className="np-idle">Nothing playing</div>
          )}

          {/* Outside the playing branch on purpose: a queue you cannot see
              until something is already playing is a queue you cannot trust. */}
          {queue.length > 0 && (
            <section className="np-card">
              <h3>
                <QueueIcon size={13} /> Next in queue
              </h3>
              <ul className="np-queue">
                {queue.slice(0, 6).map((s) => (
                  <li key={s.id}>
                    <button
                      onClick={() => {
                        setQueue((q) => q.filter((x) => x.id !== s.id));
                        void playStation(s);
                      }}
                    >
                      <StationArt station={s} size={32} />
                      <span>{s.name}</span>
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          )}
        </aside>
      )}

      <footer className="player">
        <div className="player-left">
          {player.stationId && (
            <StationArt
              station={{
                id: player.stationId,
                name: player.stationName ?? "",
              }}
              size={56}
              eager
            />
          )}
          <div className="player-meta">
            <div className="player-track">
              {player.stationId || player.filePath
                ? player.artist && player.track
                  ? `${player.artist} — ${player.track}`
                  : (player.title ?? player.stationName ?? "Local file")
                : "Nothing playing"}
            </div>
            <div className="player-sub">
              {player.filePath
                ? (player.title ?? "Local file")
                : player.stationId
                  ? player.stationName
                  : "Select a station"}
            </div>
          </div>
          {/* The strongest moment to look for more of a sound is while it is
              playing, so the action lives here rather than behind a menu. */}
          {player.artist && (
            <button
              className="row-act"
              title={`Stations that play music like ${player.artist}`}
              aria-label={`Find stations that play music like ${player.artist}`}
              onClick={() => void openArtist(player.artist!)}
            >
              <SimilarIcon />
            </button>
          )}
          {player.stationId && (
            <button
              className="row-act heart"
              data-on={saved.has(player.stationId)}
              aria-label={
                saved.has(player.stationId) ? "Remove from saved" : "Save station"
              }
              onClick={() =>
                void toggleSaved({
                  id: player.stationId!,
                  name: player.stationName ?? "",
                  countryCode: player.countryCode,
                  codec: player.codec,
                  bitrate: player.bitrate,
                  votes: 0,
                  clicks: 0,
                  tags: [],
                  observedOnly: false,
                  matchedGenre: null,
                  genreExact: false,
                  unreachable: false,
                })
              }
            >
              <HeartIcon size={15} filled={saved.has(player.stationId)} />
            </button>
          )}
        </div>

        <div className="player-centre">
          <div className="transport">
            <button
              className="t-btn"
              onClick={() => void surprise()}
              aria-label="Surprise me"
            >
              <SurpriseIcon />
            </button>
            {/* One transport, two meanings, and the label says which. For
                radio, previous/next is station history and discovery; for a
                file it is the playlist's own order. Sending a listener back
                to a station while a song is playing would be the wrong verb
                entirely. */}
            <button
              className="t-btn"
              onClick={() =>
                void (player.filePath ? api.prevFile() : previous())
              }
              disabled={!player.filePath && played.length < 2}
              aria-label={player.filePath ? "Previous track" : "Previous station"}
            >
              <PrevIcon />
            </button>
            <button
              className="t-play"
              onClick={() =>
                void (player.filePath ? togglePause() : toggle())
              }
              aria-label={
                player.filePath
                  ? player.status === "paused"
                    ? "Resume"
                    : "Pause"
                  : player.status === "playing"
                    ? "Stop"
                    : "Play"
              }
            >
              {(player.filePath
                ? player.status !== "paused"
                : player.status === "playing" ||
                  player.status === "connecting") ? (
                <PauseIcon size={15} />
              ) : (
                <PlayIcon size={15} />
              )}
            </button>
            <button
              className="t-btn"
              onClick={() => void (player.filePath ? api.nextFile() : next())}
              aria-label={
                player.filePath
                  ? "Next track"
                  : queue.length > 0
                    ? "Next in queue"
                    : "Next discovery"
              }
              data-queued={queue.length > 0 && !player.filePath}
            >
              <NextIcon />
            </button>
            <span className="t-spacer" />
          </div>
          {/* Radio is live — no duration to scrub, so it reports state and
              elapsed. A file has an inside, so it gets the seek bar radio
              deliberately never had. */}
          {player.filePath ? (
            <div className="seek-row">
              <span className="num seek-time">
                {formatElapsed(Math.floor(player.positionSecs))}
              </span>
              <input
                className="seek-bar"
                type="range"
                min={0}
                max={Math.max(1, Math.ceil(player.durationSecs ?? player.positionSecs + 1))}
                step={1}
                value={Math.min(
                  Math.floor(player.positionSecs),
                  Math.ceil(player.durationSecs ?? player.positionSecs + 1),
                )}
                aria-label="Seek"
                onChange={(e) => {
                  const v = Number(e.target.value);
                  setPlayer((p) => ({ ...p, positionSecs: v }));
                  void api.seek(v);
                }}
              />
              <span className="num seek-time">
                {player.durationSecs
                  ? formatElapsed(Math.floor(player.durationSecs))
                  : "--:--"}
              </span>
            </div>
          ) : (
            <div className="live-row">
              <span className="status-dot" data-status={player.status} />
              <span className="live-label">
                {player.status === "playing"
                  ? "LIVE"
                  : statusLabel(player).toUpperCase()}
              </span>
              <span className="live-bar" aria-hidden />
              {player.status === "playing" && player.bufferFill != null && (
                <span
                  className="num buffer-fill"
                  title="Decode-ahead buffer — low and falling means the connection is not keeping up"
                >
                  buf {Math.round(player.bufferFill * 100)}%
                </span>
              )}
              <span className="num live-time">
                {formatElapsed(player.elapsedSecs)}
              </span>
            </div>
          )}
        </div>

        <div className="player-right">
          <EqPanel
            gains={player.eqGains}
            enabled={player.eqEnabled}
            onGain={(band, db) => {
              setPlayer((p) => {
                const eqGains = [...p.eqGains];
                eqGains[band] = db;
                return { ...p, eqGains };
              });
              void api.setEqGain(band, db);
            }}
            onEnabled={(on) => {
              setPlayer((p) => ({ ...p, eqEnabled: on }));
              void api.setEqEnabled(on);
            }}
          />
          <button
            className="icon-btn"
            aria-pressed={showPanel}
            aria-label="Toggle now playing panel"
            onClick={() => setPanelPref(!showPanel)}
          >
            <PanelIcon />
          </button>
          <select
            className="device-select"
            aria-label="Output device"
            title={player.device ?? "System default output"}
            value={player.device ?? ""}
            onFocus={() => {
              void api.outputDevices().then(setDevices).catch(() => {});
            }}
            onChange={(e) => {
              const device = e.target.value || null;
              setPlayer((p) => ({ ...p, device }));
              void api.setDevice(device);
            }}
          >
            <option value="">Default output</option>
            {devices.map((d) => (
              <option key={d} value={d}>
                {d}
              </option>
            ))}
            {player.device && !devices.includes(player.device) && (
              <option value={player.device}>{player.device}</option>
            )}
          </select>
          <SpeakerIcon />
          <input
            type="range"
            min={0}
            max={100}
            value={Math.round(player.volume * 100)}
            aria-label="Volume"
            onChange={(e) => {
              const v = Number(e.target.value) / 100;
              setPlayer((p) => ({ ...p, volume: v }));
              void api.setVolume(v);
            }}
          />
          <span className="volume-value num">
            {Math.round(player.volume * 100)}%
          </span>
        </div>
      </footer>
    </div>
  );
}

/** The hour's own greeting — "Good evening" at 9am reads as a template. */
function greeting(hour: number): string {
  if (hour < 5) return "Up late";
  if (hour < 12) return "Good morning";
  if (hour < 18) return "Good afternoon";
  return "Good evening";
}

function statusLabel(player: PlayerState): string {
  switch (player.status) {
    case "connecting":
      return "Connecting";
    case "playing":
      return "Live";
    case "paused":
      return "Paused";
    case "stalled":
      return "Stalled";
    case "error":
      return player.error ?? "Failed";
    default:
      return "Idle";
  }
}
