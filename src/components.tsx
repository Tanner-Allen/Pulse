import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  api,
  formatElapsed,
  NEUTRAL_SLIDERS,
  type SongInfo,
  type Recommendation,
  type Sliders,
  type Station,
  type Taste,
} from "./api";
import { hueFor } from "./cover-colour";
import { stationName, titleCase } from "./format";
import { GenreGlyph } from "./genre-icons";
import { EqIcon, PlayIcon } from "./icons";

/** The narrowest a card may get before one fewer fits on the row. */
const CARD_MIN = 172;
const CARD_GAP = 8;

/**
 * How many whole cards fit across the shelf, and the element to measure.
 *
 * A shelf that scrolls horizontally always ends mid-card, and the cut card
 * plus its scrollbar is the loudest thing on the page. Fitting whole cards to
 * the width and showing only those is what the shelves are actually for —
 * the row is a preview, not a container.
 */
export function useFitCount() {
  const [count, setCount] = useState(5);
  const observer = useRef<ResizeObserver | null>(null);

  // A CALLBACK ref, not an object ref read from an effect. Every shelf here
  // renders conditionally — after its fetch resolves — so on the mount pass
  // `ref.current` was still null, the effect returned early, and with an
  // empty dependency array it never ran again. The observer was never
  // attached and the count stayed frozen at its initial guess of 5,
  // whatever the width. Measured: a 274px shelf laid out five 32px cards.
  // A callback ref fires when the node actually arrives, which is the only
  // moment there is anything to measure.
  const ref = useCallback((node: HTMLDivElement | null) => {
    observer.current?.disconnect();
    observer.current = null;
    if (!node) return;
    const measure = () => {
      const width = node.clientWidth;
      if (width > 0) {
        setCount(Math.max(1, Math.floor((width + CARD_GAP) / (CARD_MIN + CARD_GAP))));
      }
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(node);
    observer.current = ro;
  }, []);

  return [ref, count] as const;
}

/**
 * A genre's tile.
 *
 * Genres have no artwork, and Spotify's own answer for them is a flat colour
 * card rather than a picture — so this is the one place colour carries
 * identity. Kept darker and less saturated than Spotify's, so a wall of them
 * still reads as an instrument and never competes with the accent.
 */
export function GenreTile({
  name,
  size = 40,
  radius = 4,
}: {
  name: string;
  size?: number;
  radius?: number;
}) {
  return (
    <span
      className="tile"
      style={{
        width: size,
        height: size,
        borderRadius: radius,
        // One flat colour, not a gradient: two stops with a hue shift banded
        // visibly at this size and made a 40px tile look layered.
        background: `hsl(${hueFor(name)} 34% 30%)`,
      }}
      aria-hidden
    >
      <GenreGlyph genre={name} size={Math.round(size * 0.5)} />
    </span>
  );
}

/**
 * A labelled row of onward paths — the zero-dead-ends primitive. Wherever a
 * list can run out, one of these says where to go next. Counts ride along so
 * no chip is a mystery door.
 */
export function ChipRow({
  label,
  genres,
  onOpen,
}: {
  label: string;
  genres: { name: string; stations: number }[];
  onOpen: (name: string) => void;
}) {
  if (genres.length === 0) return null;
  return (
    <div className="chip-row">
      <span className="chip-row-label">{label}</span>
      {genres.map((g) => (
        <button key={g.name} className="chip" onClick={() => onOpen(g.name)}>
          {titleCase(g.name)}
          {/* A zero here would be a lie of precision — the now-playing chips
              come from tags, which carry no count at all. */}
          {g.stations > 0 && (
            <span className="chip-count num">
              {g.stations.toLocaleString()}
            </span>
          )}
        </button>
      ))}
    </div>
  );
}

/** Spotify's "Browse all" wall, over the taxonomy. */
export function BrowseGrid({
  genres,
  onOpen,
}: {
  genres: { name: string; stations: number }[];
  onOpen: (name: string) => void;
}) {
  if (genres.length === 0) return null;
  return (
    <section className="shelf">
      <h2 className="shelf-title">Browse all</h2>
      <div className="browse-grid">
        {genres.map((g) => (
          <button
            key={g.name}
            className="browse-card"
            // Flat and vivid, the way Spotify's genre cards are: colour is
            // this surface's only identity, and a gradient just muddied it.
            style={{ background: `hsl(${hueFor(g.name)} 50% 34%)` }}
            onClick={() => onOpen(g.name)}
          >
            {/* Name and count stack top-left; the glyph tilts into the
                bottom-right corner where Spotify puts a cover. They had been
                sharing that corner, so the number sat under the icon. */}
            <span className="browse-name">{titleCase(g.name)}</span>
            <span className="browse-count num">
              {g.stations.toLocaleString()} stations
            </span>
            <span className="browse-glyph">
              <GenreGlyph genre={g.name} size={72} />
            </span>
          </button>
        ))}
      </div>
    </section>
  );
}

/**
 * Everything known about one song, organised the way Spotify organises a
 * track: what it is, then when it came out, then context.
 *
 * The important discipline is that this is a FACTS panel, not a summary. Every
 * line is something a source said — MusicBrainz for the recording, Pulse's own
 * play log for the hearing — and each is labelled with which. Nothing here is
 * generated prose about the song, because a plausible sentence about music
 * nobody verified is exactly the estimation this project refuses everywhere
 * else. Where a fact is missing it says so; it does not fill the space.
 */
export function SongPanel({
  artist,
  title,
  onAlike,
  onClose,
}: {
  artist: string | null;
  title: string | null;
  onAlike: (artist: string) => void;
  onClose: () => void;
}) {
  const [info, setInfo] = useState<SongInfo | null>(null);
  const [state, setState] = useState<"loading" | "done" | "unknown" | "error">(
    "loading",
  );

  useEffect(() => {
    if (!artist || !title) {
      setState("unknown");
      return;
    }
    let alive = true;
    setState("loading");
    setInfo(null);
    api
      .songInfo(artist, title)
      .then((found) => {
        if (!alive) return;
        setInfo(found);
        setState(found ? "done" : "unknown");
      })
      .catch(() => alive && setState("error"));
    return () => {
      alive = false;
    };
  }, [artist, title]);

  // Escape closes it, like every other overlay in the app.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const heard = info?.heardOnStations ?? 0;

  return (
    <section className="song-panel" aria-label={`About ${title ?? "this song"}`}>
      <div className="song-head">
        <div className="song-titles">
          <h2 className="song-title">{info?.title ?? title ?? "Unknown song"}</h2>
          <button
            className="song-artist-link"
            onClick={() => (info?.artist ?? artist) && onAlike(info?.artist ?? artist!)}
          >
            {info?.artist ?? artist ?? "Unknown artist"}
          </button>
        </div>
        <button className="ghost-btn" onClick={onClose} aria-label="Close">
          Close
        </button>
      </div>

      {state === "loading" && <p className="song-note">Looking it up…</p>}
      {state === "error" && (
        <p className="song-note">Could not reach MusicBrainz just now.</p>
      )}

      {info && (
        <>
          <dl className="song-facts">
            {info.earliestRelease && (
              <div>
                <dt>Earliest release</dt>
                <dd>
                  {info.earliestRelease}
                  {info.earliestDate && (
                    <span className="num"> · {info.earliestDate}</span>
                  )}
                  {info.releaseType && <span> · {info.releaseType}</span>}
                </dd>
              </div>
            )}
            {info.lengthSecs != null && (
              <div>
                <dt>Length</dt>
                <dd className="num">{formatElapsed(Math.round(info.lengthSecs))}</dd>
              </div>
            )}
            {info.releaseCount > 0 && (
              <div>
                <dt>Appears on</dt>
                <dd>
                  <span className="num">{info.releaseCount.toLocaleString()}</span>{" "}
                  {info.releaseCount === 1 ? "release" : "releases"}
                </dd>
              </div>
            )}
            <div>
              <dt>Heard on</dt>
              <dd>
                {heard > 0 ? (
                  <>
                    <span className="num">{heard.toLocaleString()}</span>{" "}
                    {heard === 1 ? "station" : "stations"}
                  </>
                ) : (
                  "not heard on air yet"
                )}
              </dd>
            </div>
          </dl>

          {info.artistGenres.length > 0 && (
            <div className="song-sound">
              <h3>The sound of {info.artist}</h3>
              <ul className="vector compact">
                {info.artistGenres.map((g) => (
                  <li key={g.genre}>
                    <span className="vector-genre">{titleCase(g.genre)}</span>
                    <span className="vector-num num">{g.stations}%</span>
                    <span className="vector-bar" aria-hidden="true">
                      <i style={{ width: `${g.stations}%` }} />
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          )}

          {/* Where every line above came from. A panel of facts that will not
              say who said them is asking to be trusted rather than checked. */}
          <p className="song-source">
            {info.mbid
              ? "Recording facts from MusicBrainz · hearing from Pulse's own log"
              : "MusicBrainz has no matching recording · hearing from Pulse's own log"}
          </p>
        </>
      )}

      {state === "unknown" && !info && (
        <p className="song-note">
          Nothing known about this one yet — it needs an artist and a title to
          look up.
        </p>
      )}
    </section>
  );
}

/**
 * A station's logo, or a monogram when it has none.
 *
 * Roughly a third of stations publish no usable logo, so the fallback is not
 * an edge case — it has to look deliberate. The monogram takes its tint from
 * the station name so a list of them stays visually distinguishable without
 * introducing colour that means anything.
 */
export function StationArt({
  station,
  size = 40,
  radius = 4,
  fluid = false,
  onSrc,
  eager = false,
}: {
  station: Pick<Station, "id" | "name">;
  /** Rendered size, and — when `fluid` — the hint used to scale the monogram. */
  size?: number;
  radius?: number;
  /** Fill the container instead of taking a fixed box, for cards that flex. */
  fluid?: boolean;
  /** Reports the resolved image so a caller can tint a header from it. */
  onSrc?: (src: string | null) => void;
  /** Skip the visibility gate — for art that is on screen by definition. */
  eager?: boolean;
}) {
  const known = api.stationArt.peek(station.id);
  const [src, setSrc] = useState<string | null>(known ?? null);
  const [failed, setFailed] = useState(false);
  /** For a station with no logo: its top heard genre + last heard artist,
   * so the fallback mark comes from its sound, not its first letter. */
  const [badge, setBadge] = useState<{
    genre: string | null;
    artist: string | null;
  } | null>(known === null ? (api.stationBadge.peek(station.id) ?? null) : null);
  const holder = useRef<HTMLSpanElement | null>(null);
  const [near, setNear] = useState(eager || known !== undefined);

  // Only fetch art for rows the user can actually see. Opening a genre with
  // eighty results otherwise queues eighty network fetches at once, most of
  // them for rows far below the fold.
  useEffect(() => {
    const node = holder.current;
    if (!node || near) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          setNear(true);
          observer.disconnect();
        }
      },
      { rootMargin: "300px" },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, [near]);

  useEffect(() => {
    if (!near) return;
    let alive = true;
    if (api.stationArt.peek(station.id) === undefined) {
      setSrc(null);
      setFailed(false);
      // Reset with the rest of it. Left standing, one station kept showing
      // the previous station's sound-derived mark until its own badge arrived.
      setBadge(null);
    }
    api
      .stationArt(station.id)
      .then((data) => {
        if (!alive) return;
        setSrc(data);
        onSrc?.(data);
        if (!data) {
          // No logo anywhere: derive a mark from what it actually plays.
          void api
            .stationBadge(station.id)
            .then((b) => alive && setBadge(b))
            .catch(() => {});
        }
      })
      .catch(() => alive && setFailed(true));
    return () => {
      alive = false;
    };
    // onSrc is a render-scoped callback; including it would refetch every render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [station.id, near]);

  const style = fluid
    ? { borderRadius: radius }
    : { width: size, height: size, borderRadius: radius };

  if (src && !failed) {
    return (
      <img
        className="art"
        style={style}
        src={src}
        alt=""
        onError={() => setFailed(true)}
      />
    );
  }
  // A logo built from the station's own sound: the glyph is its top heard
  // genre, the hue its last heard artist. Only when the station has been
  // profiled; a never-heard station keeps the monogram.
  if (badge?.genre) {
    const seed = badge.artist ?? station.name;
    const hue = [...seed].reduce((a, c) => a + c.charCodeAt(0), 0) % 360;
    return (
      <span
        ref={holder}
        className="art tile"
        style={{ ...style, background: `hsl(${hue} 34% 30%)` }}
        aria-hidden
        title={badge.artist ? `Last heard: ${badge.artist}` : undefined}
      >
        <GenreGlyph genre={badge.genre} size={Math.round(size * 0.5)} />
      </span>
    );
  }
  const letter = station.name.trim().charAt(0).toUpperCase() || "?";
  const hue = [...station.name].reduce((a, c) => a + c.charCodeAt(0), 0) % 360;
  return (
    <span
      ref={holder}
      className="art art-fallback"
      style={{
        ...style,
        fontSize: Math.max(11, size * 0.36),
        background: `hsl(${hue} 12% 22%)`,
      }}
      aria-hidden
    >
      {letter}
    </span>
  );
}

/**
 * The cover for a set of stations: a 2×2 of its first four.
 *
 * A genre is not one station, and showing whichever result happened to rank
 * first — often as a bare monogram — made the largest element on the page both
 * arbitrary and ugly. Four tiles say "this is a collection" and survive any
 * one of them having no logo.
 */
export function GenreCover({
  stations,
  size = 168,
  onSrc,
}: {
  stations: Station[];
  size?: number;
  onSrc?: (src: string | null) => void;
}) {
  const four = stations.slice(0, 4);
  if (four.length === 0) return null;
  if (four.length < 4) {
    return (
      <StationArt
        station={four[0]!}
        size={size}
        radius={6}
        eager
        onSrc={onSrc}
      />
    );
  }
  const tile = Math.floor(size / 2);
  return (
    <span className="cover" style={{ width: size, height: size }}>
      {four.map((station) => (
        <StationArt
          key={station.id}
          station={station}
          size={tile}
          radius={0}
          eager
          // Every tile reports, because the first one is often a station with
          // no logo — taking the colour from only that one left most pages
          // with no wash at all.
          onSrc={onSrc}
        />
      ))}
    </span>
  );
}

/** A horizontal shelf of station cards, as the opening screen uses. */
/**
 * One weighting, named by its poles rather than by a number.
 *
 * The value is never shown: "0.5" would mean nothing, and the poles already
 * say what the dial does. The accent appears only once the slider is off
 * centre, so it reads as *this one is doing something* — the same rule the
 * rest of the app follows for live state.
 */
function PoleSlider({
  low,
  high,
  value,
  onChange,
}: {
  low: string;
  high: string;
  value: number;
  onChange: (value: number) => void;
}) {
  const label = value === 0 ? "balanced" : value < 0 ? low : high;
  return (
    <label className="pole" data-active={value !== 0}>
      <span className="pole-ends">
        <span data-on={value < 0}>{low}</span>
        <span data-on={value > 0}>{high}</span>
      </span>
      <input
        type="range"
        min={-1}
        max={1}
        step={0.5}
        value={value}
        aria-label={`${low} to ${high}`}
        aria-valuetext={label}
        onChange={(e) => onChange(Number(e.target.value))}
      />
    </label>
  );
}

/**
 * The three dials, behind a control rather than laid across the shelf header.
 *
 * Six pole names in a row read as one band of six words, not three pairs, and
 * no amount of gap fixed it at that width. Stacked in a popover each dial gets
 * a full-width track, and the home page keeps one shelf header per shelf.
 */
function TuneMenu({
  sliders,
  onSliders,
}: {
  sliders: Sliders;
  onSliders: (sliders: Sliders) => void;
}) {
  const [open, setOpen] = useState(false);
  const holder = useRef<HTMLDivElement | null>(null);
  const trigger = useRef<HTMLButtonElement | null>(null);
  const tuned =
    sliders.popularity !== 0 || sliders.adventure !== 0 || sliders.reach !== 0;

  useEffect(() => {
    if (!open) return;
    // Closing must hand focus back, or tabbing into the dialog and pressing
    // Escape drops it on <body> and the keyboard user restarts from the top
    // of the page. Guarded, because a click on some other control has to keep
    // the focus it just earned.
    const close = () => {
      const active = document.activeElement;
      setOpen(false);
      if (!active || active === document.body || holder.current?.contains(active)) {
        trigger.current?.focus();
      }
    };
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && close();
    const onDown = (e: PointerEvent) => {
      if (!holder.current?.contains(e.target as Node)) close();
    };
    document.addEventListener("keydown", onKey);
    document.addEventListener("pointerdown", onDown);
    return () => {
      document.removeEventListener("keydown", onKey);
      document.removeEventListener("pointerdown", onDown);
    };
  }, [open]);

  return (
    <div className="tune" ref={holder}>
      <button
        ref={trigger}
        className="show-all"
        aria-expanded={open}
        aria-haspopup="dialog"
        onClick={() => setOpen((v) => !v)}
      >
        Tune
        {/* ACCENT MEANS LIVE: lit only while a dial is actually shaping the
            shelf, so a glance at a closed menu still says whether it is on. */}
        {tuned && <span className="tune-dot" aria-label="(adjusted)" />}
      </button>
      {open && (
        <div className="tune-menu" role="dialog" aria-label="Tune For You">
          <PoleSlider
            low="Underground"
            high="Popular"
            value={sliders.popularity}
            onChange={(popularity) => onSliders({ ...sliders, popularity })}
          />
          <PoleSlider
            low="Familiar"
            high="Experimental"
            value={sliders.adventure}
            onChange={(adventure) => onSliders({ ...sliders, adventure })}
          />
          <PoleSlider
            low="Local"
            high="Worldwide"
            value={sliders.reach}
            onChange={(reach) => onSliders({ ...sliders, reach })}
          />
          {tuned && (
            <button
              className="tune-reset"
              onClick={() => onSliders(NEUTRAL_SLIDERS)}
            >
              Reset to balanced
            </button>
          )}
        </div>
      )}
    </div>
  );
}

/**
 * One recommendation.
 *
 * A 156px card cannot hold "Because you play Stoner Rock, Doom Metal" — the
 * first attempt truncated every card to *Because you play Ston…*, which is
 * the explanation reduced to noise. Under a shelf headed "For You" the
 * preamble is already implied, so the card shows the genres alone and the
 * full sentence goes to the accessible name, where it is read out in full.
 */
function ForYouCard({
  rec,
  playing,
  onPlay,
}: {
  rec: Recommendation;
  playing: boolean;
  onPlay: (recommendation: Recommendation) => void;
}) {
  const shared = rec.because.slice(0, 2).map(titleCase).join(", ");
  const fresh = rec.newToYou.map(titleCase).join(", ");
  const spoken = [
    `Play ${rec.name}`,
    shared && `because you play ${shared}`,
    fresh && `new to you: ${fresh}`,
  ]
    .filter(Boolean)
    .join(". ");

  return (
    <button
      className="card"
      data-playing={playing}
      aria-label={spoken}
      title={spoken}
      onClick={() => onPlay(rec)}
    >
      <span className="card-art">
        <StationArt station={rec} size={160} radius={6} fluid />
        <span className="card-play">
          <PlayIcon size={15} />
        </span>
      </span>
      <span className="card-name">{stationName(rec.name)}</span>
      <span className="card-sub">{shared || rec.countryCode || "station"}</span>
      {fresh && <span className="card-note">New to you · {fresh}</span>}
    </button>
  );
}

/**
 * The personal shelf. Empty until the listener has actually listened — the
 * alternative is filling "For you" with popular stations, which would make
 * every explanation on the page a lie.
 */
export function ForYouShelf({
  recommendations,
  taste,
  sliders,
  onSliders,
  playingId,
  onPlay,
}: {
  recommendations: Recommendation[];
  /** Null while the profile is still being read. */
  taste: Taste | null;
  sliders: Sliders;
  onSliders: (sliders: Sliders) => void;
  playingId: number | null;
  onPlay: (recommendation: Recommendation) => void;
}) {
  const [row, fit] = useFitCount();
  if (!taste) return null;

  if (taste.stationsCounted === 0) {
    return (
      <section className="shelf">
        <header className="shelf-head">
          <h2 className="shelf-title">For You</h2>
        </header>
        <p className="shelf-empty">
          Pulse learns from what you play, not from what you star.
          {taste.listensCounted > 0
            ? ` You've sampled ${taste.listensCounted} ${
                taste.listensCounted === 1 ? "station" : "stations"
              } without staying on one — give something half a minute and it starts listening back.`
            : " Play anything for a few minutes and your recommendations appear here."}
        </p>
      </section>
    );
  }

  return (
    <section className="shelf">
      <header className="shelf-head">
        <h2 className="shelf-title">For You</h2>
        <TuneMenu sliders={sliders} onSliders={onSliders} />
      </header>
      {recommendations.length === 0 ? (
        <p className="shelf-empty">
          Nothing here matches those settings that you haven't already played.
        </p>
      ) : (
        <div
          className="shelf-row"
          ref={row}
          style={{ ["--cols" as string]: fit }}
        >
          {recommendations.slice(0, fit).map((rec) => (
            <ForYouCard
              key={rec.id}
              rec={rec}
              playing={playingId === rec.id}
              onPlay={onPlay}
            />
          ))}
        </div>
      )}
    </section>
  );
}

export function Shelf({
  title,
  stations,
  playingId,
  onPlay,
  onShowAll,
}: {
  title: string;
  stations: Station[];
  playingId: number | null;
  onPlay: (station: Station) => void;
  onShowAll?: () => void;
}) {
  const [row, fit] = useFitCount();
  if (stations.length === 0) return null;
  return (
    <section className="shelf">
      <header className="shelf-head">
        <h2 className="shelf-title">{title}</h2>
        {onShowAll && (
          <button className="show-all" onClick={onShowAll}>
            Show all
          </button>
        )}
      </header>
      <div
        className="shelf-row"
        ref={row}
        style={{ ["--cols" as string]: fit }}
      >
        {stations.slice(0, fit).map((station) => (
          <button
            key={station.id}
            className="card"
            data-playing={playingId === station.id}
            onClick={() => onPlay(station)}
          >
            <span className="card-art">
              <StationArt station={station} size={160} radius={6} fluid />
              <span className="card-play">
                <PlayIcon size={15} />
              </span>
            </span>
            <span className="card-name">{stationName(station.name)}</span>
            <span className="card-sub">
              {station.tags.slice(0, 2).map(titleCase).join(" · ") ||
                station.countryCode ||
                "station"}
            </span>
          </button>
        ))}
      </div>
    </section>
  );
}

/** One thing the palette can do: an action, or a place to go. */
export interface Command {
  id: string;
  label: string;
  /** Grouping shown as a section heading — "Actions", "Genres", "Countries". */
  group: string;
  /** Shown right-aligned: a station count, a shortcut. */
  hint?: string;
  run: () => void;
}

/**
 * Ctrl+K. Search finds stations; this runs the app.
 *
 * Deliberately a listbox rather than a second search field: the results are a
 * fixed, known set, so arrow keys and Enter are the whole interaction and the
 * selected option is announced through `aria-activedescendant` instead of
 * moving focus off the input.
 */
export function CommandPalette({
  commands,
  onClose,
}: {
  commands: Command[];
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const input = useRef<HTMLInputElement | null>(null);
  const list = useRef<HTMLDivElement | null>(null);

  const matches = useMemo(() => {
    const q = query.trim().toLowerCase();
    const hit = q
      ? commands.filter((c) => c.label.toLowerCase().includes(q))
      : commands;
    return hit.slice(0, 40);
  }, [commands, query]);

  // A filtered list whose selection stayed put would run whatever happened to
  // land under an old index.
  useEffect(() => setActive(0), [query]);

  useEffect(() => {
    input.current?.focus();
  }, []);

  useEffect(() => {
    list.current
      ?.querySelector<HTMLElement>('[data-active="true"]')
      ?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setActive((i) => Math.min(i + 1, matches.length - 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((i) => Math.max(i - 1, 0));
    } else if (e.key === "Home") {
      e.preventDefault();
      setActive(0);
    } else if (e.key === "End") {
      e.preventDefault();
      setActive(matches.length - 1);
    } else if (e.key === "Enter") {
      e.preventDefault();
      const cmd = matches[active];
      if (cmd) {
        cmd.run();
        onClose();
      }
    } else if (e.key === "Escape") {
      e.preventDefault();
      onClose();
    }
  };

  let lastGroup = "";
  return (
    <div className="palette-scrim" onPointerDown={onClose}>
      <div
        className="palette"
        role="dialog"
        aria-modal="true"
        aria-label="Command palette"
        onPointerDown={(e) => e.stopPropagation()}
      >
        <input
          ref={input}
          className="palette-input"
          value={query}
          placeholder="Run a command, or jump to a genre"
          aria-label="Run a command, or jump to a genre"
          role="combobox"
          aria-expanded="true"
          aria-controls="palette-list"
          aria-activedescendant={
            matches[active] ? `palette-${matches[active].id}` : undefined
          }
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={onKey}
        />
        <div className="palette-list" id="palette-list" role="listbox" ref={list}>
          {matches.length === 0 ? (
            <p className="palette-empty">Nothing matches “{query.trim()}”</p>
          ) : (
            matches.map((c, i) => {
              const heading = c.group !== lastGroup ? c.group : null;
              lastGroup = c.group;
              return (
                <div key={c.id}>
                  {heading && <div className="palette-group">{heading}</div>}
                  <div
                    id={`palette-${c.id}`}
                    role="option"
                    aria-selected={i === active}
                    data-active={i === active}
                    className="palette-row"
                    onPointerEnter={() => setActive(i)}
                    onClick={() => {
                      c.run();
                      onClose();
                    }}
                  >
                    <span className="palette-label">{c.label}</span>
                    {c.hint && <span className="palette-hint num">{c.hint}</span>}
                  </div>
                </div>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
}

/** Band labels for the ten ISO centres, sized for a 22px column. */
const EQ_LABELS = ["31", "63", "125", "250", "500", "1K", "2K", "4K", "8K", "16K"];

/**
 * The graphic EQ, as a popover off the player bar.
 *
 * Ten vertical sliders — the layout every EQ has had since hardware, because
 * the curve you draw with the thumbs IS the frequency response. One EQ for
 * radio and files; the values live on the player thread and survive station
 * changes, so this panel is a remote control, not an owner.
 */
export function EqPanel({
  gains,
  enabled,
  onGain,
  onEnabled,
}: {
  gains: number[];
  enabled: boolean;
  onGain: (band: number, db: number) => void;
  onEnabled: (on: boolean) => void;
}) {
  const [open, setOpen] = useState(false);
  const holder = useRef<HTMLDivElement | null>(null);
  const trigger = useRef<HTMLButtonElement | null>(null);
  const active = enabled && gains.some((g) => g !== 0);

  useEffect(() => {
    if (!open) return;
    // Closing hands focus back — the fault that shipped twice before the
    // rule stuck: focus() on <body> silently does nothing.
    const close = () => {
      const el = document.activeElement;
      setOpen(false);
      if (!el || el === document.body || holder.current?.contains(el)) {
        trigger.current?.focus();
      }
    };
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && close();
    const onDown = (e: PointerEvent) => {
      if (!holder.current?.contains(e.target as Node)) close();
    };
    document.addEventListener("keydown", onKey);
    document.addEventListener("pointerdown", onDown);
    return () => {
      document.removeEventListener("keydown", onKey);
      document.removeEventListener("pointerdown", onDown);
    };
  }, [open]);

  return (
    <div className="eq" ref={holder}>
      <button
        ref={trigger}
        className="icon-btn"
        aria-expanded={open}
        aria-haspopup="dialog"
        aria-label="Equalizer"
        // ACCENT MEANS LIVE: lit only while the EQ is actually shaping sound.
        data-live={active}
        onClick={() => setOpen((v) => !v)}
      >
        <EqIcon />
      </button>
      {open && (
        <div className="eq-menu" role="dialog" aria-label="Equalizer">
          <div className="eq-bands">
            {EQ_LABELS.map((label, band) => (
              <label key={label} className="eq-band">
                <span className="eq-db num">
                  {(gains[band] ?? 0) > 0 ? "+" : ""}
                  {Math.round(gains[band] ?? 0)}
                </span>
                <input
                  className="eq-slider"
                  type="range"
                  min={-12}
                  max={12}
                  step={1}
                  value={gains[band] ?? 0}
                  aria-label={`${label} Hz`}
                  aria-valuetext={`${Math.round(gains[band] ?? 0)} decibels at ${label} hertz`}
                  onChange={(e) => onGain(band, Number(e.target.value))}
                />
                <span className="eq-hz">{label}</span>
              </label>
            ))}
          </div>
          <div className="eq-foot">
            <label className="eq-toggle">
              <input
                type="checkbox"
                checked={enabled}
                onChange={(e) => onEnabled(e.target.checked)}
              />
              <span>EQ on</span>
            </label>
            <button
              className="tune-reset"
              onClick={() => EQ_LABELS.forEach((_, band) => onGain(band, 0))}
            >
              Flatten
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
