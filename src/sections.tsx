import { useCallback, useEffect, useRef, useState } from "react";
import {
  api,
  formatElapsed,
  type Discovery,
  type LocalFolderInfo,
  type LocalTrack,
  type MusicSources,
  type PlayerState,
  type ScanReport,
} from "./api";
import { GenreTile, SongPanel } from "./components";
import { PlayIcon, SimilarIcon } from "./icons";

/**
 * A track's own embedded cover, fetched only once it is near the viewport.
 * Extracted from the card so the table rows can carry art too — SoundCloud's
 * playlist is a list of covers, and a table of text rows beside a shelf of
 * covers reads as two different products.
 */
export function TrackArt({ path, size = 40 }: { path: string; size?: number }) {
  // Seen before: no observer, no round trip, no tile-then-cover flash.
  const known = api.trackArt.peek(path);
  const [art, setArt] = useState<string | null>(known ?? null);
  const [near, setNear] = useState(known !== undefined);
  const holder = useRef<HTMLSpanElement | null>(null);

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
      { rootMargin: "200px" },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, [near]);

  useEffect(() => {
    if (!near) return;
    let alive = true;
    api
      .trackArt(path)
      .then((src) => alive && setArt(src))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [near, path]);

  return (
    <span className="row-art" ref={holder} style={{ width: size, height: size }}>
      {art ? <img src={art} alt="" /> : <GenreTile name={path} size={size} radius={4} />}
    </span>
  );
}

/** m:ss for a track length; a dash when the container did not say. */
function trackLength(secs: number | null): string {
  return secs == null ? "–:––" : formatElapsed(Math.round(secs));
}

/**
 * One track table for every local view — home slices, playlists, search.
 * Same bones as the station table: dense rows, a hover/focus play, and a way
 * onward (alike) on every row. The playing row carries the accent, which
 * still means exactly one thing.
 */
function TrackTable({
  tracks,
  player,
  onAlike,
  onOpen,
}: {
  tracks: LocalTrack[];
  player: PlayerState;
  onAlike: (artist: string) => void;
  /** Open the song's own facts. */
  onOpen: (track: LocalTrack) => void;
}) {
  if (tracks.length === 0) return null;
  const queue = tracks.map((t) => t.path);
  return (
    // SoundCloud's playlist shape: a numbered list of covers, artist and
    // title on one line, length on the right. No header row — a playlist is
    // a running order, not a spreadsheet, and the columns were labelling
    // themselves for a table nobody sorts.
    <ol className="tracks-list">
      {tracks.map((track, i) => {
        const playing = player.filePath === track.path;
        // The list on screen IS the queue -- in the order shown, so what
        // plays next is what the listener can see coming.
        const play = () => void api.playLocalFile(track.path, queue);
        return (
          <li key={track.id} className="track-row" data-playing={playing}>
            <span className="row-index num">{i + 1}</span>
            <button
              className="row-play"
              aria-label={`Play ${track.title ?? track.path}`}
              onClick={play}
            >
              <TrackArt path={track.path} size={40} />
              <span className="row-play-mark">
                <PlayIcon size={13} />
              </span>
            </button>
            <button
              className="row-text"
              onClick={() => onOpen(track)}
              title="Everything known about this song"
            >
              <span className="row-artist">{track.artist ?? "Unknown artist"}</span>
              <span className="row-dot">·</span>
              <span className="row-title">{track.title ?? "Untitled"}</span>
            </button>
            <span className="row-len num">{trackLength(track.durationSecs)}</span>
            {track.artist && (
              <button
                className="row-act"
                title={`Music like ${track.artist}`}
                aria-label={`Find music like ${track.artist}`}
                onClick={() => onAlike(track.artist!)}
              >
                <SimilarIcon />
              </button>
            )}
          </li>
        );
      })}
    </ol>
  );
}

/**
 * A song as a card — the way SoundCloud's home shows tracks. The cover is
 * the file's own embedded art, fetched lazily so a shelf of cards costs
 * only what is actually on screen; a track without art gets the tile.
 */
export function TrackCard({
  track,
  playing,
  queue,
  onAlike,
}: {
  track: LocalTrack;
  /** The shelf this card sits in, so playing it plays the shelf. */
  queue: string[];
  playing: boolean;
  onAlike: (artist: string) => void;
}) {
  const known = api.trackArt.peek(track.path);
  const [art, setArt] = useState<string | null>(known ?? null);
  const [near, setNear] = useState(known !== undefined);
  const holder = useRef<HTMLDivElement | null>(null);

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
      { rootMargin: "200px" },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, [near]);

  useEffect(() => {
    if (!near) return;
    let alive = true;
    api
      .trackArt(track.path)
      .then((src) => alive && setArt(src))
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [near, track.path]);

  return (
    <div className="track-card" ref={holder} data-playing={playing}>
      <button
        className="track-card-main"
        aria-label={`Play ${track.title ?? track.path}`}
        onClick={() => void api.playLocalFile(track.path, queue)}
      >
        <span className="track-card-art">
          {art ? (
            <img src={art} alt="" />
          ) : (
            <GenreTile name={track.artist ?? track.title ?? "track"} size={132} radius={6} />
          )}
          <span className="card-play track-card-play">
            <PlayIcon size={15} />
          </span>
        </span>
        <span className="folder-name">{track.title ?? "Untitled"}</span>
        <span className="folder-count">{track.artist ?? "Unknown artist"}</span>
      </button>
      {track.artist && (
        <button
          className="row-act track-card-alike"
          title={`Music like ${track.artist}`}
          aria-label={`Find music like ${track.artist}`}
          onClick={() => onAlike(track.artist!)}
        >
          <SimilarIcon />
        </button>
      )}
    </div>
  );
}

/** A playlist card: real cover art where the archive has it. */
export function FolderCard({
  folder,
  onOpen,
}: {
  folder: LocalFolderInfo;
  onOpen: () => void;
}) {
  const name = folder.name || "Downloads";
  return (
    // Named explicitly: the two spans concatenate into "Liked Tracks611
    // tracks" when a screen reader builds the name from content alone.
    <button
      className="folder-card"
      aria-label={`Open ${name}, ${folder.tracks.toLocaleString()} tracks`}
      onClick={onOpen}
    >
      {folder.cover ? (
        <img className="folder-cover" src={folder.cover} alt="" />
      ) : (
        <GenreTile name={folder.name || "downloads"} size={132} radius={6} />
      )}
      <span className="folder-name">{name}</span>
      <span className="folder-count num">
        {folder.tracks.toLocaleString()} tracks
      </span>
    </button>
  );
}

type MusicTab = "home" | "tracks" | "playlists" | "discover" | "activity";

/** What the section showed last; a remount starts from here and refreshes. */
const kept = {
  sources: null as MusicSources | null,
  folders: [] as LocalFolderInfo[],
  /** The unfiltered list only — a playlist's or a search's rows are not it. */
  tracks: [] as LocalTrack[],
  recent: [] as LocalTrack[],
};

/**
 * The listener's music, one section: their folders and the SoundCloud
 * archive in a single library, browsed the way SoundCloud's own home works —
 * shelves of covers first, the full table one tab away. The downloader is
 * still fronted, never reimplemented; its buttons live on Activity.
 */
export function MusicSection({
  player,
  onAlike,
  initialFolder = null,
}: {
  player: PlayerState;
  onAlike: (artist: string) => void;
  /** Land on this playlist directly — the radio home's shelf jumps here. */
  initialFolder?: string | null;
}) {
  const [tab, setTab] = useState<MusicTab>(initialFolder ? "playlists" : "home");
  /** The song whose facts are open, if any. */
  const [openSong, setOpenSong] = useState<LocalTrack | null>(null);
  const [sources, setSources] = useState<MusicSources | null>(kept.sources);
  const [folders, setFolders] = useState<LocalFolderInfo[]>(kept.folders);
  const [openFolder, setOpenFolder] = useState<string | null>(initialFolder);
  const [tracks, setTracks] = useState<LocalTrack[]>(
    initialFolder ? [] : kept.tracks,
  );
  const [recent, setRecent] = useState<LocalTrack[]>(kept.recent);

  useEffect(() => {
    kept.sources = sources;
    kept.folders = folders;
    kept.recent = recent;
    if (!openFolder && !query) kept.tracks = tracks;
  });
  const [discovery, setDiscovery] = useState<Discovery | null>(null);
  const [discovering, setDiscovering] = useState(false);
  const [query, setQuery] = useState("");
  const [scanning, setScanning] = useState(false);
  const [reports, setReports] = useState<ScanReport[]>([]);
  const [status, setStatus] = useState("");
  const [statusBusy, setStatusBusy] = useState(false);
  const [downloadArg, setDownloadArg] = useState("");
  const [notice, setNotice] = useState<string | null>(null);

  const scRoot = sources?.soundcloudRoot ?? null;

  const refreshSources = useCallback(() => {
    api.musicSources().then(setSources).catch(() => setSources(null));
  }, []);

  useEffect(refreshSources, [refreshSources]);

  // The playlist shelf: every root's folders, the archive's first (it has
  // the covers). Names keep their root so opening one filters correctly.
  // Keyed on the roots' names, not the sources object: the seeded value and
  // the refreshed one are equal, and an object key fetched every shelf twice.
  const rootsKey = [...(scRoot ? [scRoot] : []), ...(sources?.roots ?? [])].join(
    "|",
  );
  useEffect(() => {
    let alive = true;
    void (async () => {
      const roots = rootsKey ? rootsKey.split("|") : [];
      const all: LocalFolderInfo[] = [];
      for (const root of roots) {
        try {
          const own = await api.localFolders(root);
          all.push(...own.map((f) => ({ ...f, root })));
        } catch {
          // A root that cannot list keeps the others' shelves intact.
        }
      }
      if (alive) setFolders(all);
    })();
    return () => {
      alive = false;
    };
  }, [rootsKey]);

  // Track lists: the open playlist, or the search, or the full table.
  useEffect(() => {
    const id = setTimeout(() => {
      const folder = folders.find((f) => f.name === openFolder);
      void api
        .localTracks({
          root: folder?.root ?? null,
          folder: openFolder,
          query: query || null,
          limit: 1000,
        })
        .then(setTracks)
        .catch(() => setTracks([]));
    }, 160);
    return () => clearTimeout(id);
  }, [openFolder, query, folders]);

  // Home shelves.
  useEffect(() => {
    if (tab !== "home") return;
    api.recentTracks(12).then(setRecent).catch(() => setRecent([]));
  }, [tab]);

  // Discovery is on demand: it is a real query over the whole corpus.
  const runDiscovery = useCallback(() => {
    setDiscovering(true);
    api
      .discoverMusic(12)
      .then(setDiscovery)
      .catch(() => setDiscovery(null))
      .finally(() => setDiscovering(false));
  }, []);

  useEffect(() => {
    if (tab === "discover" && !discovery && !discovering) runDiscovery();
  }, [tab, discovery, discovering, runDiscovery]);

  const scan = async () => {
    setScanning(true);
    try {
      setReports(await api.scanMusic());
      refreshSources();
    } catch (e) {
      setNotice(String(e));
    } finally {
      setScanning(false);
    }
  };

  const showStatus = async () => {
    setStatusBusy(true);
    try {
      setStatus(await api.scStatus());
    } catch (e) {
      setStatus(String(e));
    } finally {
      setStatusBusy(false);
    }
  };

  return (
    <div className="section-body">
      <div className="section-head">
        <h1 className="section-title">Music</h1>
        <div className="section-tools">
          <input
            className="section-search"
            value={query}
            placeholder="Search your music"
            aria-label="Search your music"
            onChange={(e) => setQuery(e.target.value)}
          />
          <button
            className="ghost-btn"
            onClick={() => void scan()}
            disabled={scanning}
          >
            {scanning ? "Scanning…" : "Scan"}
          </button>
        </div>
      </div>

      <div className="chips section-tabs" role="tablist" aria-label="Music views">
        {(
          [
            ["home", "Home"],
            ["tracks", "All tracks"],
            ["playlists", "Playlists"],
            ["discover", "Discover"],
            ["activity", "Activity"],
          ] as [MusicTab, string][]
        ).map(([key, label]) => (
          <button
            key={key}
            className="chip"
            role="tab"
            aria-selected={tab === key}
            aria-pressed={tab === key}
            onClick={() => {
              setTab(key);
              if (key !== "playlists") setOpenFolder(null);
            }}
          >
            {label}
          </button>
        ))}
      </div>

      {openSong && (
        <SongPanel
          artist={openSong.artist}
          title={openSong.title}
          onAlike={onAlike}
          onClose={() => setOpenSong(null)}
        />
      )}
      {notice && <p className="scan-report">{notice}</p>}
      {reports.length > 0 && (
        <p className="scan-report">
          {reports
            .map((r) => {
              const name = r.root.split(/[\\/]/).pop();
              return r.error
                ? `${name}: ${r.error}`
                : `${name}: ${r.seen} seen, ${r.added} added, ${r.removed} removed`;
            })
            .join(" · ")}
        </p>
      )}

      {/* A search overrides whatever tab is showing: typing means "find it". */}
      {query ? (
        tracks.length === 0 ? (
          <div className="empty">
            <div className="empty-title">Nothing matches</div>
            <div className="empty-body">
              The search covers artist, title, album and playlist.
            </div>
          </div>
        ) : (
          <TrackTable tracks={tracks} player={player} onAlike={onAlike} onOpen={setOpenSong} />
        )
      ) : tab === "home" ? (
        <>
          {folders.length === 0 && recent.length === 0 ? (
            <div className="empty">
              <div className="empty-title">No music indexed yet</div>
              <div className="empty-body">
                Press Scan — the SoundCloud archive is found automatically.
                Add more folders on the Playlists tab.
              </div>
            </div>
          ) : (
            <>
              <section className="home-shelf">
                <h2 className="songs-title">Your playlists</h2>
                <div className="folder-grid">
                  {folders.slice(0, 6).map((folder) => (
                    <FolderCard
                      key={`${folder.root}-${folder.name}`}
                      folder={folder}
                      onOpen={() => {
                        setTab("playlists");
                        setOpenFolder(folder.name);
                      }}
                    />
                  ))}
                </div>
              </section>
              {recent.length > 0 && (
                <section className="home-shelf">
                  <h2 className="songs-title">Recently added</h2>
                  <div className="folder-grid">
                    {recent.map((track) => (
                      <TrackCard
                        key={track.id}
                        track={track}
                        playing={player.filePath === track.path}
                        queue={recent.map((t) => t.path)}
                        onAlike={onAlike}
                      />
                    ))}
                  </div>
                </section>
              )}
            </>
          )}
        </>
      ) : tab === "tracks" ? (
        tracks.length === 0 ? (
          <div className="empty">
            <div className="empty-title">No music indexed yet</div>
            <div className="empty-body">Press Scan to index your folders.</div>
          </div>
        ) : (
          <TrackTable tracks={tracks} player={player} onAlike={onAlike} onOpen={setOpenSong} />
        )
      ) : tab === "playlists" ? (
        <>
          {openFolder ? (
            <h2 className="songs-title playlist-open-title">{openFolder}</h2>
          ) : (
            <>
              <div className="folder-grid">
                {folders.map((folder) => (
                  <FolderCard
                    key={`${folder.root}-${folder.name}`}
                    folder={folder}
                    onOpen={() => setOpenFolder(folder.name)}
                  />
                ))}
              </div>
            </>
          )}
          {openFolder &&
            (tracks.length === 0 ? (
              <div className="empty">
                <div className="empty-title">Nothing here yet</div>
                <div className="empty-body">Scan indexes this folder too.</div>
              </div>
            ) : (
              <TrackTable tracks={tracks} player={player} onAlike={onAlike} onOpen={setOpenSong} />
            ))}
        </>
      ) : tab === "discover" ? (
        <div className="discover-body">
          {(discovering || discovery) && (
            <p className="discover-basis">
              {discovering ? (
                "Reading…"
              ) : (
                <>
                  <span className="num">{discovery!.recognised}</span> of{" "}
                  <span className="num">{discovery!.localArtists}</span> artists
                  recognised
                </>
              )}
            </p>
          )}
          {discovery && discovery.artists.length > 0 && (
            <>
              <section className="home-shelf">
                <h2 className="songs-title">Artists your library points at</h2>
                <div className="chip-row">
                  {discovery.artists.map((a) => (
                    <button
                      key={a.name}
                      className="chip"
                      onClick={() => onAlike(a.name)}
                      title={a.because.join(", ")}
                    >
                      {a.name}
                    </button>
                  ))}
                </div>
              </section>
              {discovery.songs.length > 0 && (
                <section className="home-shelf">
                  <h2 className="songs-title">Songs by them, heard on air</h2>
                  <ul className="songs-list">
                    {discovery.songs.map((song) => (
                      <li key={`${song.artist}-${song.track}`}>
                        <button
                          className="song-artist"
                          onClick={() => onAlike(song.artist)}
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
              <button
                className="ghost-btn discover-again"
                onClick={runDiscovery}
                disabled={discovering}
              >
                {discovering ? "Reading…" : "Refresh"}
              </button>
            </>
          )}
          {discovery && discovery.artists.length === 0 && !discovering && (
            <div className="empty">
              <div className="empty-title">Not enough to go on yet</div>
              <div className="empty-body">
                {discovery.recognised === 0
                  ? "None of your artists are in MusicBrainz yet."
                  : "No shared genres with anyone new yet."}
              </div>
            </div>
          )}
        </div>
      ) : (
        /* activity */
        <div className="sc-activity">
          <div className="sc-download">
            <input
              value={downloadArg}
              placeholder="SoundCloud/YouTube URL, or a search…"
              aria-label="Download a track by URL or search"
              onChange={(e) => setDownloadArg(e.target.value)}
            />
            <button
              className="ghost-btn"
              onClick={() => {
                void api
                  .scRun("download", downloadArg)
                  .then(() => {
                    setNotice(`Download started: ${downloadArg}`);
                    setDownloadArg("");
                  })
                  .catch((e) => setNotice(String(e)));
              }}
            >
              Download
            </button>
            <button
              className="ghost-btn"
              onClick={() => {
                void api
                  .scRun("sync", null)
                  .then(() => setNotice("Sync started — refresh status to follow it"))
                  .catch((e) => setNotice(String(e)));
              }}
            >
              Sync
            </button>
            <button className="ghost-btn" onClick={() => void showStatus()}>
              {statusBusy ? "Checking…" : "Refresh status"}
            </button>
          </div>
          {/* The downloader's own words, verbatim — Pulse does not paraphrase
              a tool that already reports honestly. */}
          <pre className="sc-status">
            {statusBusy
              ? "Asking the downloader…"
              : status || "No status yet — press Refresh."}
          </pre>
        </div>
      )}
    </div>
  );
}
