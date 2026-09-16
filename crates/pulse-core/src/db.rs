use std::path::Path;

use rusqlite::{Connection, OptionalExtension};

use crate::Result;

const SCHEMA_V1: &str = "
CREATE TABLE meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE stations (
  id             INTEGER PRIMARY KEY,
  uuid           TEXT NOT NULL UNIQUE,
  name           TEXT NOT NULL,
  stream_url     TEXT NOT NULL,
  homepage       TEXT,
  favicon        TEXT,
  country        TEXT,
  country_code   TEXT,
  state          TEXT,
  languages      TEXT,
  codec          TEXT,
  bitrate        INTEGER,
  is_hls         INTEGER NOT NULL DEFAULT 0,
  ssl_error      INTEGER NOT NULL DEFAULT 0,
  votes          INTEGER NOT NULL DEFAULT 0,
  click_count    INTEGER NOT NULL DEFAULT 0,
  click_trend    INTEGER NOT NULL DEFAULT 0,
  geo_lat        REAL,
  geo_lon        REAL,
  last_check_ok  INTEGER NOT NULL DEFAULT 0,
  last_check_utc TEXT,
  changed_utc    TEXT,
  first_seen_utc TEXT NOT NULL,
  updated_utc    TEXT NOT NULL
);
CREATE INDEX idx_stations_country ON stations(country_code);

CREATE TABLE tags (
  id   INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE
);

CREATE TABLE station_tags (
  station_id INTEGER NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
  tag_id     INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
  PRIMARY KEY (station_id, tag_id)
);
CREATE INDEX idx_station_tags_tag ON station_tags(tag_id);

CREATE VIRTUAL TABLE station_fts USING fts5(name, tags, country, languages);
";

const SCHEMA_V2: &str = "
CREATE TABLE genres (
  id   INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE
);

-- A graph, not a tree: metalcore descends from both metal and hardcore punk.
CREATE TABLE genre_parents (
  child_id  INTEGER NOT NULL REFERENCES genres(id) ON DELETE CASCADE,
  parent_id INTEGER NOT NULL REFERENCES genres(id) ON DELETE CASCADE,
  PRIMARY KEY (child_id, parent_id)
);
CREATE INDEX idx_genre_parents_parent ON genre_parents(parent_id);

CREATE TABLE genre_aliases (
  alias    TEXT PRIMARY KEY,
  genre_id INTEGER NOT NULL REFERENCES genres(id) ON DELETE CASCADE
);

CREATE TABLE station_genres (
  station_id INTEGER NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
  genre_id   INTEGER NOT NULL REFERENCES genres(id) ON DELETE CASCADE,
  PRIMARY KEY (station_id, genre_id)
);
CREATE INDEX idx_station_genres_genre ON station_genres(genre_id);
";

const SCHEMA_V3: &str = "
CREATE TABLE artists (
  id           INTEGER PRIMARY KEY,
  mbid         TEXT UNIQUE,
  name         TEXT NOT NULL,
  -- The folded form the parsed stream title matched on.
  lookup_key   TEXT NOT NULL UNIQUE,
  country      TEXT,
  -- MusicBrainz's own confidence in the match, kept so a weak identification
  -- can be revisited rather than silently trusted forever.
  match_score  INTEGER NOT NULL DEFAULT 0,
  resolved_utc TEXT NOT NULL
);

-- The artist's genre vector: community tag weights mapped onto our taxonomy.
CREATE TABLE artist_genres (
  artist_id INTEGER NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
  genre_id  INTEGER NOT NULL REFERENCES genres(id) ON DELETE CASCADE,
  weight    REAL NOT NULL,
  PRIMARY KEY (artist_id, genre_id)
);
CREATE INDEX idx_artist_genres_genre ON artist_genres(genre_id);
";

const SCHEMA_V4: &str = "
-- What a station was actually heard playing. The whole product rests on this
-- table: directory tags say what a station claims, plays say what it does.
CREATE TABLE plays (
  id           INTEGER PRIMARY KEY,
  station_id   INTEGER NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
  -- Kept verbatim so a parsing rule can be changed and re-run over history.
  raw_title    TEXT NOT NULL,
  artist_name  TEXT,
  track_name   TEXT,
  -- Filled in later by the resolver; MusicBrainz allows one request a second,
  -- so identification never happens during a sweep.
  artist_id    INTEGER REFERENCES artists(id) ON DELETE SET NULL,
  observed_utc TEXT NOT NULL
);
CREATE INDEX idx_plays_station ON plays(station_id, observed_utc);
CREATE INDEX idx_plays_artist ON plays(artist_id);
CREATE INDEX idx_plays_unresolved ON plays(artist_name) WHERE artist_id IS NULL;
";

const SCHEMA_V5: &str = "
CREATE TABLE favourites (
  station_id INTEGER PRIMARY KEY REFERENCES stations(id) ON DELETE CASCADE,
  added_utc  TEXT NOT NULL
);
";

const SCHEMA_V14: &str = "
-- The local music library: files under roots the listener configured. A
-- track's playlist is its parent folder, which is exactly how the SoundCloud
-- downloader lays its archive out -- one folder per playlist.
CREATE TABLE local_tracks (
  id            INTEGER PRIMARY KEY,
  path          TEXT NOT NULL UNIQUE,
  root          TEXT NOT NULL,
  -- Parent folder relative to the root; '' means the root itself.
  folder        TEXT NOT NULL,
  artist        TEXT,
  title         TEXT,
  album         TEXT,
  duration_secs REAL,
  -- Unix mtime at last scan, so a rescan can skip the unchanged.
  file_mtime    INTEGER NOT NULL,
  scanned_utc   TEXT NOT NULL
);
CREATE INDEX idx_local_tracks_root ON local_tracks(root);
CREATE INDEX idx_local_tracks_folder ON local_tracks(root, folder);
";

const SCHEMA_V13: &str = "
-- When the play logger last *visited* a station, whatever came of it.
--
-- The sweep used to order by the newest row in `plays`, so a station that
-- connects and never announces stayed NULL forever and sorted to the front of
-- every single run. France Info (89,980 votes) was dialled on all three
-- sweeps and produced nothing each time; 40,000 visits reached only 19,689
-- distinct stations. Remembering the visit is what stops the logger
-- re-proving the same silence.
ALTER TABLE stations ADD COLUMN swept_utc TEXT;
CREATE INDEX idx_stations_swept ON stations(swept_utc);
";

const SCHEMA_V12: &str = "
-- Names MusicBrainz was asked about and had nothing for. Without this every
-- resolve run re-asks about the same 3,594 misses at one request a second --
-- an hour of traffic to be told 'no' again.
--
-- Only a real answer lands here. A transport failure (MusicBrainz 503s under
-- load) is not evidence the artist does not exist, and recording it as one
-- would corrupt the confidence this table is meant to protect.
CREATE TABLE artist_misses (
  lookup_key  TEXT PRIMARY KEY,
  checked_utc TEXT NOT NULL
);
";

const SCHEMA_V11: &str = "
-- Where a station's genre came from. Until now `station_genres` held only
-- what a station *claims*, so discovery ran entirely on tags the project's
-- own thesis calls marketing: WALM claims comedy and easy listening, is
-- heard playing Jimmie Lunceford, and a search for jazz could never find it.
-- Both flags, not one source column: a genre can be claimed AND heard, and
-- that agreement is itself worth knowing.
ALTER TABLE station_genres ADD COLUMN claimed INTEGER NOT NULL DEFAULT 1;
ALTER TABLE station_genres ADD COLUMN observed INTEGER NOT NULL DEFAULT 0;
";

const SCHEMA_V10: &str = "
-- What the listener actually played, and for how long. Favourites are the
-- only signal Pulse had, and they are rare and deliberate; dwell time is
-- abundant and honest. A thirty-second visit is a rejection and reads as one.
CREATE TABLE listens (
  id          INTEGER PRIMARY KEY,
  station_id  INTEGER NOT NULL REFERENCES stations(id) ON DELETE CASCADE,
  started_utc TEXT NOT NULL,
  seconds     INTEGER NOT NULL
);
CREATE INDEX idx_listens_station ON listens(station_id, started_utc);
";

const SCHEMA_V9: &str = "
-- Repair bitrates already stored in bits per second, and drop the ones no
-- unit makes sense of. Ingest now normalises these, but 51k rows predate it.
UPDATE stations SET bitrate = bitrate / 1000 WHERE bitrate >= 10000;
UPDATE stations SET bitrate = NULL WHERE bitrate IS NOT NULL AND (bitrate < 8 OR bitrate > 2000);
";

const SCHEMA_V8: &str = "
-- Which facet a tag belongs to. Only 977 of 11,769 tags name a genre; the
-- rest are era, place, language, format or noise, and are filters in their
-- own right rather than data to discard.
ALTER TABLE tags ADD COLUMN facet TEXT;
-- The normalised value where one exists: a decade's first year, a country.
ALTER TABLE tags ADD COLUMN facet_value TEXT;
CREATE INDEX idx_tags_facet ON tags(facet, facet_value);
";

const SCHEMA_V7: &str = "
-- Pulse's own verdict on a stream, because the directory's is not reliable:
-- every ingested row claims last_check_ok = 1, yet a tenth will not connect.
ALTER TABLE stations ADD COLUMN health_checked_utc TEXT;
-- ok · no_audio · playlist · unreachable
ALTER TABLE stations ADD COLUMN health_kind TEXT;
ALTER TABLE stations ADD COLUMN health_ms INTEGER;
-- Consecutive failures. One is a bad moment; several is a dead station.
ALTER TABLE stations ADD COLUMN health_fails INTEGER NOT NULL DEFAULT 0;
CREATE INDEX idx_stations_health ON stations(health_checked_utc);
";

const SCHEMA_V6: &str = "
-- NULL means this record is the one to show. Anything else points at the
-- record that represents the same stream; 17% of the directory is duplicates.
ALTER TABLE stations ADD COLUMN canonical_id INTEGER REFERENCES stations(id);
CREATE INDEX idx_stations_canonical ON stations(canonical_id);
CREATE INDEX idx_stations_stream_url ON stations(stream_url);
";

/// What is known about individual songs, cached so a view costs nothing.
///
/// Keyed by the same folding `artists.lookup_key` uses, so the two spellings
/// a stream and a file give one song collapse to one row. A row with a null
/// `mbid` is a recorded MISS: MusicBrainz was asked and had nothing, which is
/// worth remembering so it is not asked again on every view.
const SCHEMA_V15: &str = "
CREATE TABLE songs (
  artist_key       TEXT NOT NULL,
  title_key        TEXT NOT NULL,
  artist           TEXT NOT NULL,
  title            TEXT NOT NULL,
  length_secs      REAL,
  earliest_release TEXT,
  -- Verbatim from MusicBrainz: '1982', '1982-05' and '1982-05-03' are
  -- different claims and the precision is part of the fact.
  earliest_date    TEXT,
  release_type     TEXT,
  release_count    INTEGER NOT NULL DEFAULT 0,
  mbid             TEXT,
  fetched_utc      TEXT NOT NULL,
  PRIMARY KEY (artist_key, title_key)
);
";

pub fn open_db(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    let conn = Connection::open(path)?;
    // WAL so reads stay live during ingest; FULL, not NORMAL, because this
    // database is the product and NORMAL can drop the last commits on power
    // loss with everything still sitting in an un-checkpointed log.
    conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get::<_, String>(0))?;
    // Wait for a writer rather than failing instantly. The app and a sweeping
    // CLI hold separate connections to the same file, and without this the
    // second one to want the write lock gets SQLITE_BUSY on the spot.
    conn.execute_batch(
        "PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;",
    )?;
    // Measured 2026-08-16: a trivial indexed COUNT took 4.3s cold and 4ms
    // warm — the background resolver's writes keep evicting the default
    // 2MB page cache, so every first click paid seconds of cold disk reads
    // and the interface read as dead. 64MB of page cache holds the hot set;
    // 256MB of mmap lets the OS share the whole 117MB file across the app,
    // the CLI and the sweeps instead of each keeping a private copy.
    conn.execute_batch("PRAGMA cache_size=-64000; PRAGMA mmap_size=268435456;")?;
    register_functions(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

/// SQLite's own LOWER() and LIKE fold ASCII only, so a query lowercased in
/// Rust can never match a column holding uppercase non-ASCII — 49 of the
/// first 2,205 indexed tracks carried such titles, and searching them
/// returned nothing in any casing. ULOWER is Rust's full Unicode lowercase,
/// registered on every connection so both sides of a comparison fold alike.
fn register_functions(conn: &Connection) -> Result<()> {
    use rusqlite::functions::FunctionFlags;
    conn.create_scalar_function(
        "ufold",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            // artists.lookup_key's own folding -- lowercase, punctuation
            // stripped, whitespace collapsed -- exposed to SQL so a join
            // against lookup_key can fold its other side THE SAME WAY.
            // ULOWER alone lowercases: "Wu-Tang Clan" keeps its hyphen while
            // the stored key is "wutang clan", and twelve held artists were
            // voting nothing in discovery because of exactly that mismatch.
            // NULL in, NULL out, the way SQL's own string functions behave.
            // `plays.artist_name` and `track_name` are nullable -- a stream
            // that announced something unparseable leaves them so -- and
            // demanding a String failed the entire query instead of skipping
            // the row. Found by running `pulse song`, not by reading it.
            let s: Option<String> = ctx.get(0)?;
            Ok(s.map(|s| crate::artist::lookup_key(&s)))
        },
    )?;
    conn.create_scalar_function(
        "ulower",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            // Same contract as UFOLD above: a null folds to a null rather
            // than failing the statement.
            let s: Option<String> = ctx.get(0)?;
            Ok(s.map(|s| s.to_lowercase()))
        },
    )?;
    Ok(())
}

/// In-memory database with the full schema, for tests.
pub fn open_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    register_functions(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 1 {
        conn.execute_batch(SCHEMA_V1)?;
        conn.execute_batch("PRAGMA user_version = 1;")?;
    }
    if version < 2 {
        conn.execute_batch(SCHEMA_V2)?;
        conn.execute_batch("PRAGMA user_version = 2;")?;
    }
    if version < 3 {
        conn.execute_batch(SCHEMA_V3)?;
        conn.execute_batch("PRAGMA user_version = 3;")?;
    }
    if version < 4 {
        conn.execute_batch(SCHEMA_V4)?;
        conn.execute_batch("PRAGMA user_version = 4;")?;
    }
    if version < 5 {
        conn.execute_batch(SCHEMA_V5)?;
        conn.execute_batch("PRAGMA user_version = 5;")?;
    }
    if version < 6 {
        conn.execute_batch(SCHEMA_V6)?;
        conn.execute_batch("PRAGMA user_version = 6;")?;
    }
    if version < 7 {
        conn.execute_batch(SCHEMA_V7)?;
        conn.execute_batch("PRAGMA user_version = 7;")?;
    }
    if version < 8 {
        conn.execute_batch(SCHEMA_V8)?;
        conn.execute_batch("PRAGMA user_version = 8;")?;
    }
    if version < 9 {
        conn.execute_batch(SCHEMA_V9)?;
        conn.execute_batch("PRAGMA user_version = 9;")?;
    }
    if version < 10 {
        conn.execute_batch(SCHEMA_V10)?;
        conn.execute_batch("PRAGMA user_version = 10;")?;
    }
    if version < 11 {
        conn.execute_batch(SCHEMA_V11)?;
        conn.execute_batch("PRAGMA user_version = 11;")?;
    }
    if version < 12 {
        conn.execute_batch(SCHEMA_V12)?;
        conn.execute_batch("PRAGMA user_version = 12;")?;
    }
    if version < 13 {
        conn.execute_batch(SCHEMA_V13)?;
        conn.execute_batch("PRAGMA user_version = 13;")?;
        // Backfill from what is known: a station with a play was certainly
        // visited. The silent ones stay NULL and are swept next, which is
        // exactly the backlog this column exists to work through.
        conn.execute_batch(
            "UPDATE stations SET swept_utc = \
               (SELECT MAX(observed_utc) FROM plays p WHERE p.station_id = stations.id) \
             WHERE EXISTS (SELECT 1 FROM plays p WHERE p.station_id = stations.id);",
        )?;
    }
    if version < 14 {
        conn.execute_batch(SCHEMA_V14)?;
        conn.execute_batch("PRAGMA user_version = 14;")?;
    }
    if version < 15 {
        conn.execute_batch(SCHEMA_V15)?;
        conn.execute_batch("PRAGMA user_version = 15;")?;
    }
    Ok(())
}

/// Flush the WAL into the main file; call before exit so the database never
/// depends on an un-checkpointed log.
pub fn checkpoint(conn: &Connection) -> Result<()> {
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(())
}

pub fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key, value],
    )?;
    Ok(())
}

pub fn get_meta(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
        .optional()?)
}

#[derive(Debug)]
pub struct DbStats {
    pub stations: i64,
    pub tags: i64,
    pub countries: i64,
    pub genres: i64,
    /// Stations carrying a genre they *claim*. What the coverage figure means.
    pub stations_with_genre: i64,
    /// Stations carrying a genre Pulse *heard*, which is a different fact.
    pub stations_heard: i64,
}

pub fn stats(conn: &Connection) -> Result<DbStats> {
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0));
    // Counts describe what the user can actually reach, so duplicates are
    // excluded — reporting 61,661 stations when 10,574 are the same streams
    // twice over would be a number that flatters rather than informs.
    Ok(DbStats {
        stations: count("SELECT COUNT(*) FROM stations WHERE canonical_id IS NULL")?,
        tags: count("SELECT COUNT(*) FROM tags")?,
        countries: count(
            "SELECT COUNT(DISTINCT country_code) FROM stations \
             WHERE country_code IS NOT NULL AND canonical_id IS NULL",
        )?,
        genres: count("SELECT COUNT(*) FROM genres")?,
        // Claimed and heard are counted apart. Mixing them made one number
        // mean two things: the tag-mapping coverage this figure has always
        // tracked, and how far the observed-play sweep has got.
        stations_with_genre: count(
            "SELECT COUNT(DISTINCT sg.station_id) FROM station_genres sg \
             JOIN stations s ON s.id = sg.station_id \
             WHERE s.canonical_id IS NULL AND sg.claimed = 1",
        )?,
        stations_heard: count(
            "SELECT COUNT(DISTINCT sg.station_id) FROM station_genres sg \
             JOIN stations s ON s.id = sg.station_id \
             WHERE s.canonical_id IS NULL AND sg.observed = 1",
        )?,
    })
}

#[cfg(test)]
mod tests {
    /// A sweeping CLI and the app hold separate connections to one file. With
    /// no busy timeout the second writer gets SQLITE_BUSY immediately instead
    /// of waiting, which surfaces as a failed save rather than a slow one.
    #[test]
    fn open_db_waits_for_a_busy_writer() {
        let dir = std::env::temp_dir().join(format!("pulse-busy-{}", std::process::id()));
        let path = dir.join("pulse.db");
        let conn = super::open_db(&path).expect("open");
        let timeout: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .expect("pragma readable");
        assert!(
            timeout >= 5000,
            "busy_timeout was {timeout}ms; a concurrent writer will fail instead of waiting"
        );
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
