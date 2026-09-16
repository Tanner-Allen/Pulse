//! The observed-play record: what stations are actually heard playing.
//!
//! This is the part of Pulse that no directory has. A station's tags are what
//! it says about itself, and they are wrong often enough to be useless —
//! France Info, a news service, is tagged `lofi` because its stream is 32 kbps.
//! Its plays are not wrong, because they are observations.
//!
//! The sweep is built around a measured fact: **stations that announce, announce
//! immediately, and yield does not improve with listening time** (53% at a
//! twelve-second window, 52% at fifty). So this visits many stations briefly
//! rather than holding a few connections open, which is both cheaper and, on
//! the evidence, no less effective.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};

use crate::icy::artist_is_station_ident;
use crate::stream::{stream_client, IcyStream};
use crate::Result;

/// One heard title, before it has been identified.
#[derive(Debug, Clone)]
pub struct Observation {
    pub station_id: i64,
    pub raw_title: String,
    pub artist_name: Option<String>,
    pub track_name: Option<String>,
    pub observed_utc: String,
}

/// A station to visit: identity, name (for ident detection) and stream.
pub type Target = (i64, String, String);

#[derive(Debug, Default, Clone, Copy)]
pub struct SweepStats {
    pub visited: usize,
    pub heard: usize,
    pub silent: usize,
    pub unreachable: usize,
}

/// Visit each station briefly and collect whatever it announces.
pub fn sweep(
    targets: &[Target],
    dwell: Duration,
    threads: usize,
) -> (Vec<Observation>, SweepStats) {
    let found = Mutex::new(Vec::<Observation>::new());
    let stats = Mutex::new(SweepStats::default());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = threads.clamp(1, 16).min(targets.len().max(1));
    // A budget slightly over the dwell: enough for a slow connect, not enough
    // for one dead station to hold up the sweep.
    let budget = dwell + Duration::from_secs(8);

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let Ok(client) = stream_client(Some(budget)) else {
                    return;
                };
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((id, name, url)) = targets.get(i) else {
                        return;
                    };
                    let heard = visit(&client, *id, name, url, dwell);
                    let mut s = stats.lock().expect("sweep stats");
                    s.visited += 1;
                    match &heard {
                        Some(_) => s.heard += 1,
                        None => s.silent += 1,
                    }
                    drop(s);
                    if let Some(observation) = heard {
                        found.lock().expect("sweep results").push(observation);
                    }
                }
            });
        }
    });

    let mut stats = stats.into_inner().expect("sweep stats");
    let observations = found.into_inner().expect("sweep results");
    stats.unreachable = stats.visited - stats.heard - stats.silent;
    (observations, stats)
}

fn visit(
    client: &reqwest::blocking::Client,
    station_id: i64,
    station_name: &str,
    url: &str,
    dwell: Duration,
) -> Option<Observation> {
    let mut stream = IcyStream::connect(client, url).ok()?;
    if !stream.has_metadata() {
        return None;
    }
    let deadline = Instant::now() + dwell;
    let mut buf = vec![0u8; 16 * 1024];
    while Instant::now() < deadline {
        let Ok(Some((_, events))) = stream.read_chunk(&mut buf) else {
            break;
        };
        for np in events {
            // A station announcing itself is not a song. Logging it would put
            // the station's own name into its play history as an artist.
            if np
                .artist
                .as_deref()
                .is_some_and(|a| artist_is_station_ident(a, station_name))
            {
                continue;
            }
            return Some(Observation {
                station_id,
                raw_title: np.title,
                artist_name: np.artist,
                track_name: np.track,
                observed_utc: np.at_utc,
            });
        }
    }
    None
}

/// Store observations, skipping a repeat of what a station last announced.
///
/// A station holding the same title across two sweeps is one play, not two;
/// counting it twice would let a quiet station dominate its own profile.
/// Mark stations as visited, whatever the visit produced.
///
/// Called with every target in a batch, not just the ones that announced —
/// that asymmetry is precisely what made the sweep re-dial the same silent
/// stations on every run.
pub fn record_visits(conn: &mut Connection, station_ids: &[i64]) -> Result<()> {
    let now = crate::now_utc();
    let tx = conn.transaction()?;
    {
        let mut mark = tx.prepare("UPDATE stations SET swept_utc = ?2 WHERE id = ?1")?;
        for id in station_ids {
            mark.execute(params![id, now])?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn record(conn: &mut Connection, observations: &[Observation]) -> Result<usize> {
    let tx = conn.transaction()?;
    let mut stored = 0;
    for obs in observations {
        let last: Option<String> = tx
            .prepare_cached(
                "SELECT raw_title FROM plays WHERE station_id = ?1 \
                 ORDER BY observed_utc DESC, id DESC LIMIT 1",
            )?
            .query_row([obs.station_id], |r| r.get(0))
            .ok();
        if last.as_deref() == Some(obs.raw_title.as_str()) {
            continue;
        }
        tx.prepare_cached(
            "INSERT INTO plays (station_id, raw_title, artist_name, track_name, observed_utc) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![
            obs.station_id,
            obs.raw_title,
            obs.artist_name,
            obs.track_name,
            obs.observed_utc
        ])?;
        stored += 1;
    }
    tx.commit()?;
    Ok(stored)
}

/// How much longer a station that has never announced waits before it is due
/// again. Long enough that depth sweeps spend their time where profiles are
/// actually built, short enough that a station which starts announcing is
/// found within a fortnight.
const SILENT_COOLDOWN: &str = "+14 days";

/// Stations worth visiting: those the directory believes work, least recently
/// observed first, so repeated sweeps spread across the library.
pub fn targets_for_sweep(conn: &Connection, limit: usize) -> Result<Vec<Target>> {
    // Pulse's own verdict, not the directory's. Every one of the 51,149
    // ingested rows claims `last_check_ok = 1`, and 10,561 of them are
    // confirmed dead by two consecutive checks of our own — sweeping on the
    // directory's word spends a fifth of every run dialling streams already
    // known not to answer. Stations never health-checked are still eligible;
    // only the confirmed-dead are skipped.
    // Ordered by when the station was last *visited*, not by its newest play.
    // Keyed on plays, a station that connects and never announces stays NULL
    // forever and sorts first on every run: France Info was dialled on three
    // consecutive sweeps and produced nothing each time, and 40,000 visits
    // reached only 19,689 distinct stations. Silence is a result, and a
    // result has to be recorded or the work repeats.
    // A station that has never announced is treated as if it were swept
    // `SILENT_COOLDOWN_DAYS` later than it was, so it comes due less often
    // than one that talks. 33% of eligible stations have never announced, and
    // Phase 1 measured that announcing is a property of the station rather
    // than of how long you wait — so re-dialling them as often as the
    // talkative ones spends a third of every depth sweep learning nothing.
    // They are delayed, never excluded: a station can start announcing, and
    // only a revisit would ever discover that.
    let mut stmt = conn.prepare(
        "SELECT s.id, s.name, s.stream_url \
         FROM stations s \
         WHERE s.canonical_id IS NULL AND s.health_fails < 2 \
         ORDER BY s.swept_utc IS NOT NULL, \
                  CASE WHEN EXISTS (SELECT 1 FROM plays p WHERE p.station_id = s.id) \
                       THEN s.swept_utc \
                       ELSE datetime(s.swept_utc, ?2) END, \
                  s.votes DESC \
         LIMIT ?1",
    )?;
    let rows = stmt
        .query_map(params![limit as i64, SILENT_COOLDOWN], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<std::result::Result<Vec<Target>, _>>()?;
    Ok(rows)
}

// No longer `Copy`: it carries the first failure's message now.
#[derive(Debug, Default, Clone)]
pub struct ResolveStats {
    pub attempted: usize,
    pub identified: usize,
    /// MusicBrainz answered and had nothing. Recorded, so it is not re-asked.
    pub unknown: usize,
    /// Refused before asking: the name is a genre. Permanent, so recorded.
    pub refused: usize,
    /// Could not ask at all. Not recorded, and retried next run.
    pub unreachable: usize,
    /// Why the first unreachable one failed.
    ///
    /// Not knowing this cost a diagnosis: a whole run reported "15 could not
    /// be asked" for names as findable as Kate Bush and Bob Marley, and the
    /// reason had been thrown away at the `Err(_)`. A failure class that
    /// cannot say what went wrong is a failure class that gets blamed on the
    /// network by default.
    pub first_error: Option<String>,
}

/// How long a "MusicBrainz has nothing" answer stands before it is worth
/// asking again. The catalogue grows and Pulse's title parsing improves, so a
/// miss is a stale fact rather than a permanent one.
const MISS_TTL_DAYS: i64 = 30;

/// The key a name is remembered under.
///
/// ⚑ This must be computed in Rust on *both* sides. The first version wrote
/// the key with Rust's `to_lowercase()` and matched it with SQLite's
/// `LOWER()`, which folds ASCII only: `LOWER('ЛЮБЭ')` comes back unchanged
/// and never equals the stored `любэ`. 166 of 5,658 remembered misses — the
/// Cyrillic, Greek and accented-Latin ones — were re-asked forever, which is
/// precisely the waste this table exists to stop.
pub fn miss_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// The timestamp a miss must be newer than to still count. Stored times are
/// RFC-3339 UTC and compare lexicographically, so a plain string is enough.
fn miss_horizon() -> String {
    (chrono::Utc::now() - chrono::Duration::days(MISS_TTL_DAYS))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Identify the artists behind logged plays, slowly and politely.
pub fn resolve_pending(
    conn: &mut Connection,
    client: &reqwest::blocking::Client,
    limit: usize,
    mut progress: impl FnMut(&str, bool),
) -> Result<ResolveStats> {
    // Skip names MusicBrainz has already answered "no" about, until the miss
    // is old enough to be worth re-asking: the catalogue grows and our title
    // parsing improves, so a miss expires rather than being permanent.
    // Candidates come back unfiltered and the miss check happens in Rust, so
    // the key is folded the same way it was written. Over-fetching covers the
    // names that will be dropped.
    let horizon = miss_horizon();
    let fresh_misses: std::collections::HashSet<String> = conn
        .prepare("SELECT lookup_key FROM artist_misses WHERE checked_utc > ?1")?
        .query_map([&horizon], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<_, _>>()?;

    let names: Vec<String> = conn
        .prepare(
            "SELECT p.artist_name, COUNT(*) n FROM plays p \
             WHERE p.artist_id IS NULL AND p.artist_name IS NOT NULL \
             GROUP BY p.artist_name ORDER BY n DESC",
        )?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<String>, _>>()?
        .into_iter()
        .filter(|n| !fresh_misses.contains(&miss_key(n)))
        .take(limit)
        .collect();

    let mut stats = ResolveStats::default();
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            std::thread::sleep(crate::musicbrainz::RATE_LIMIT);
        }
        stats.attempted += 1;
        // A name that is a genre is refused by the resolver, and a transport
        // failure is not evidence of anything — neither may be recorded as
        // "this artist does not exist".
        match crate::artist::resolve_and_store(conn, client, name) {
            Ok(Some(artist)) => {
                conn.execute(
                    "UPDATE plays SET artist_id = ?1 WHERE artist_name = ?2 AND artist_id IS NULL",
                    params![artist.id, name],
                )?;
                stats.identified += 1;
                progress(name, true);
            }
            // MusicBrainz answered and had nothing: worth remembering, so the
            // next run does not spend a second asking again.
            Ok(None) => {
                conn.execute(
                    "INSERT INTO artist_misses(lookup_key, checked_utc) VALUES (?1, ?2) \
                     ON CONFLICT(lookup_key) DO UPDATE SET checked_utc = excluded.checked_utc",
                    params![miss_key(name), crate::now_utc()],
                )?;
                stats.unknown += 1;
                progress(name, false);
            }
            // Refused before asking, and the refusal is permanent: "Techno"
            // will not stop being a genre. Remembering it is what stops the
            // name consuming a slot on every run from now to forever. The
            // misses table is the "do not ask about this again for a while"
            // list, which is exactly the right shelf even though the reason
            // differs from a MusicBrainz miss — hence its own counter, so the
            // run reports what actually happened.
            Err(crate::Error::NotAnArtist(_)) => {
                conn.execute(
                    "INSERT INTO artist_misses(lookup_key, checked_utc) VALUES (?1, ?2) \
                     ON CONFLICT(lookup_key) DO UPDATE SET checked_utc = excluded.checked_utc",
                    params![miss_key(name), crate::now_utc()],
                )?;
                stats.refused += 1;
                progress(name, false);
            }
            // Could not ask. Recording this as "no such artist" is exactly the
            // corruption the confidence scores exist to prevent — but keep the
            // reason, or an outage and a bug look identical from the outside.
            Err(e) => {
                stats.unreachable += 1;
                if stats.first_error.is_none() {
                    stats.first_error = Some(e.to_string());
                }
                progress(name, false);
            }
        }
    }
    Ok(stats)
}

#[derive(Debug, Clone)]
pub struct ObservedGenre {
    pub name: String,
    /// Share of the station's identified plays, 0..1.
    pub share: f64,
    pub plays: i64,
}

#[derive(Debug, Clone, Default)]
pub struct StationProfile {
    pub plays: i64,
    pub identified: i64,
    pub claimed: Vec<String>,
    pub observed: Vec<ObservedGenre>,
    pub top_artists: Vec<(String, i64)>,
}

/// What a station actually plays, next to what it says it plays.
///
/// The observed side is built from the genre vectors of the artists heard on
/// it — so a station is described by the music it broadcasts rather than by a
/// tag field its owner filled in once.
/// How much of a station's observed genre weight a genre must hold before it
/// is written back as evidence. One artist's long tail is not what a station
/// plays; a tenth of everything heard there is.
const OBSERVED_FLOOR: f64 = 0.10;

#[derive(Debug, Default, Clone, Copy)]
/// Totals after the write, never deltas from it. `SeedStats` made exactly this
/// mistake once: a re-run reported "0 parent links" because nothing new was
/// inserted, which read as if the data had vanished. Here the delta was worse
/// than useless — it *fell* from 8,258 to 7,317 while the real figure nearly
/// doubled, because rows written by the previous run no longer counted as new.
pub struct ObservedMapStats {
    /// Stations carrying at least one heard genre.
    pub stations: usize,
    /// Genre links backed by something heard.
    pub links: usize,
    /// Links for a genre the station never claimed — the whole point.
    pub heard_only: usize,
    /// Links where the claim and the evidence agree, which says the station's
    /// own tags can be trusted.
    pub corroborated: usize,
}

/// Write what stations were *heard* playing into the genre index discovery
/// actually reads.
///
/// Until this existed the observed-play record was a report: WALM claims
/// comedy and easy listening, is heard playing Jimmie Lunceford, and a search
/// for jazz could never find it. The project's thesis is that tags are
/// marketing and plays are truth — but only claimed tags reached
/// `station_genres`, so discovery ran entirely on the marketing.
///
/// Idempotent: observed flags are rebuilt from the plays each run, so a genre
/// a station has stopped playing stops being evidence for it.
pub fn map_observed_genres(conn: &mut Connection) -> Result<ObservedMapStats> {
    // Every station with an identified play, and the genre weight its artists
    // carry. Summed per station, then kept if it clears the floor.
    let rows: Vec<(i64, i64, f64)> = conn
        .prepare(
            "SELECT p.station_id, ag.genre_id, SUM(ag.weight) w \
             FROM plays p JOIN artist_genres ag ON ag.artist_id = p.artist_id \
             WHERE p.artist_id IS NOT NULL \
             GROUP BY p.station_id, ag.genre_id",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;

    let mut by_station: HashMap<i64, Vec<(i64, f64)>> = HashMap::new();
    for (station_id, genre_id, weight) in rows {
        by_station.entry(station_id).or_default().push((genre_id, weight));
    }

    let tx = conn.transaction()?;
    tx.execute("UPDATE station_genres SET observed = 0", [])?;
    {
        let mut insert = tx.prepare(
            "INSERT INTO station_genres(station_id, genre_id, claimed, observed) \
             VALUES (?1, ?2, 0, 1) \
             ON CONFLICT(station_id, genre_id) DO UPDATE SET observed = 1",
        )?;
        for (station_id, genres) in &by_station {
            let total: f64 = genres.iter().map(|(_, w)| *w).sum();
            if total <= 0.0 {
                continue;
            }
            for (genre_id, weight) in genres {
                if weight / total >= OBSERVED_FLOOR {
                    insert.execute(params![station_id, genre_id])?;
                }
            }
        }
    }
    tx.execute("DELETE FROM station_genres WHERE claimed = 0 AND observed = 0", [])?;
    tx.commit()?;

    // Counted from the table afterwards, so a re-run reports what is there
    // rather than what this particular call happened to add.
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).map(|n| n as usize);
    Ok(ObservedMapStats {
        stations: count("SELECT COUNT(DISTINCT station_id) FROM station_genres WHERE observed = 1")?,
        links: count("SELECT COUNT(*) FROM station_genres WHERE observed = 1")?,
        heard_only: count(
            "SELECT COUNT(*) FROM station_genres WHERE observed = 1 AND claimed = 0",
        )?,
        corroborated: count(
            "SELECT COUNT(*) FROM station_genres WHERE observed = 1 AND claimed = 1",
        )?,
    })
}

pub fn profile(conn: &Connection, station_id: i64) -> Result<StationProfile> {
    let plays: i64 = conn.query_row(
        "SELECT COUNT(*) FROM plays WHERE station_id = ?1",
        [station_id],
        |r| r.get(0),
    )?;
    let identified: i64 = conn.query_row(
        "SELECT COUNT(*) FROM plays WHERE station_id = ?1 AND artist_id IS NOT NULL",
        [station_id],
        |r| r.get(0),
    )?;

    let claimed: Vec<String> = conn
        .prepare(
            // claimed = 1 only. Observed genres live in this table too now,
            // and listing them here would have the station "claiming" the
            // very genre the next section reports it was heard playing.
            "SELECT g.name FROM station_genres sg JOIN genres g ON g.id = sg.genre_id \
             WHERE sg.station_id = ?1 AND sg.claimed = 1 ORDER BY g.name",
        )?
        .query_map([station_id], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;

    let top_artists: Vec<(String, i64)> = conn
        .prepare(
            "SELECT a.name, COUNT(*) n FROM plays p JOIN artists a ON a.id = p.artist_id \
             WHERE p.station_id = ?1 GROUP BY a.id ORDER BY n DESC, a.name LIMIT 8",
        )?
        .query_map([station_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;

    // Each identified play contributes its artist's genre weights; the result
    // is normalised so stations with different play counts stay comparable.
    let mut weights: HashMap<String, (f64, i64)> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT g.name, ag.weight FROM plays p \
         JOIN artist_genres ag ON ag.artist_id = p.artist_id \
         JOIN genres g ON g.id = ag.genre_id \
         WHERE p.station_id = ?1",
    )?;
    for row in stmt.query_map([station_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
    })? {
        let (genre, weight) = row?;
        let entry = weights.entry(genre).or_insert((0.0, 0));
        entry.0 += weight;
        entry.1 += 1;
    }
    let total: f64 = weights.values().map(|(w, _)| *w).sum();
    let mut observed: Vec<ObservedGenre> = weights
        .into_iter()
        .map(|(name, (weight, plays))| ObservedGenre {
            name,
            share: if total > 0.0 { weight / total } else { 0.0 },
            plays,
        })
        .collect();
    observed.sort_by(|a, b| b.share.total_cmp(&a.share).then_with(|| a.name.cmp(&b.name)));
    observed.truncate(12);

    Ok(StationProfile {
        plays,
        identified,
        claimed,
        observed,
        top_artists,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_memory;
    use crate::ingest::{upsert_stations, RbStation};
    use crate::taxonomy::{load_seed, map_station_tags, TaxonomySeed};

    fn setup() -> Connection {
        let mut conn = open_memory().unwrap();
        load_seed(
            &mut conn,
            &TaxonomySeed {
                source: "test".into(),
                generated_utc: "2026-08-04T00:00:00Z".into(),
                genres: vec!["metal".into(), "progressive metal".into(), "news".into()],
                edges: vec![("progressive metal".into(), "metal".into())],
                aliases: vec![],
            },
        )
        .unwrap();
        upsert_stations(
            &mut conn,
            &[RbStation {
                stationuuid: "u1".into(),
                name: "Lofi Talk FM".into(),
                url: "http://example.com/s".into(),
                // What it claims. The plays below say otherwise.
                tags: "news".into(),
                ..Default::default()
            }],
        )
        .unwrap();
        map_station_tags(&mut conn).unwrap();
        conn
    }

    #[test]
    fn a_remembered_miss_is_not_asked_about_again() {
        let conn = setup();
        let station: i64 = conn
            .query_row("SELECT id FROM stations WHERE uuid = 'u1'", [], |r| r.get(0))
            .unwrap();
        for name in ["Real Band", "Nocturne No. 2", "ЛЮБЭ"] {
            conn.execute(
                "INSERT INTO plays(station_id, raw_title, artist_name, observed_utc) \
                 VALUES (?1, ?2, ?3, '2026-08-07T00:00:00Z')",
                params![station, format!("{name} - Something"), name],
            )
            .unwrap();
        }

        // Mirrors resolve_pending: candidates from SQL, miss check in Rust,
        // so the key is folded exactly the way it was written.
        let pending = |c: &Connection| -> Vec<String> {
            let fresh: std::collections::HashSet<String> = c
                .prepare("SELECT lookup_key FROM artist_misses WHERE checked_utc > ?1")
                .unwrap()
                .query_map([miss_horizon()], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<std::result::Result<_, _>>()
                .unwrap();
            let mut out: Vec<String> = c
                .prepare(
                    "SELECT p.artist_name FROM plays p \
                     WHERE p.artist_id IS NULL AND p.artist_name IS NOT NULL \
                     GROUP BY p.artist_name",
                )
                .unwrap()
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<std::result::Result<Vec<String>, _>>()
                .unwrap()
                .into_iter()
                .filter(|n| !fresh.contains(&miss_key(n)))
                .collect();
            out.sort();
            out
        };
        assert_eq!(pending(&conn).len(), 3, "all start pending");

        // MusicBrainz answered and had nothing for the track title.
        conn.execute(
            "INSERT INTO artist_misses(lookup_key, checked_utc) VALUES (?1, ?2)",
            params!["nocturne no. 2", crate::now_utc()],
        )
        .unwrap();
        // A Cyrillic name too: SQLite's LOWER() folds ASCII only, so the
        // original SQL-side comparison silently never matched these and
        // re-asked them on every run.
        conn.execute(
            "INSERT INTO artist_misses(lookup_key, checked_utc) VALUES (?1, ?2)",
            params![miss_key("ЛЮБЭ"), crate::now_utc()],
        )
        .unwrap();
        assert_eq!(
            pending(&conn),
            ["Real Band"],
            "a remembered miss costs no further requests, whatever its script"
        );

        // An answer old enough to be worth re-asking comes back into the queue:
        // the catalogue grows and title parsing improves.
        conn.execute(
            "UPDATE artist_misses SET checked_utc = '2020-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
        assert_eq!(pending(&conn).len(), 3, "a stale miss expires");
    }

    #[test]
    fn what_a_station_was_heard_playing_becomes_findable() {
        let mut conn = setup(); // "Lofi Talk FM" claims only "news"
        let station: i64 = conn
            .query_row("SELECT id FROM stations WHERE uuid = 'u1'", [], |r| r.get(0))
            .unwrap();
        let metal: i64 = conn
            .query_row("SELECT id FROM genres WHERE name = 'metal'", [], |r| r.get(0))
            .unwrap();
        conn.execute(
            "INSERT INTO artists(name, lookup_key, match_score, resolved_utc) \
             VALUES ('Some Band','some band',100,'2026-08-07T00:00:00Z')",
            [],
        )
        .unwrap();
        let artist: i64 = conn
            .query_row("SELECT id FROM artists LIMIT 1", [], |r| r.get(0))
            .unwrap();
        conn.execute(
            "INSERT INTO artist_genres(artist_id, genre_id, weight) VALUES (?1, ?2, 1.0)",
            params![artist, metal],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO plays(station_id, raw_title, artist_name, artist_id, observed_utc) \
             VALUES (?1, 'Some Band - A Song', 'Some Band', ?2, '2026-08-07T00:00:00Z')",
            params![station, artist],
        )
        .unwrap();

        let claims_metal = |c: &Connection| -> bool {
            c.query_row(
                "SELECT COUNT(*) FROM station_genres WHERE station_id=?1 AND genre_id=?2",
                params![station, metal],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
                > 0
        };
        assert!(!claims_metal(&conn), "it never claimed metal");

        let stats = map_observed_genres(&mut conn).unwrap();
        assert_eq!(stats.heard_only, 1, "one genre, heard and never claimed");
        assert_eq!(stats.corroborated, 0);
        // Re-running must report the same totals, not zero: the delta version
        // of this counter fell as the real figure grew.
        let again = map_observed_genres(&mut conn).unwrap();
        assert_eq!(again.heard_only, stats.heard_only, "totals, not deltas");
        assert_eq!(again.links, stats.links);
        assert!(claims_metal(&conn), "being heard playing it makes it findable");

        // The load-bearing part: re-mapping the claimed tags must not throw
        // the observed verdict away.
        crate::taxonomy::map_station_tags(&mut conn).unwrap();
        assert!(
            claims_metal(&conn),
            "a re-map of claimed tags must not wipe what was heard"
        );
        let (claimed, observed): (i64, i64) = conn
            .query_row(
                "SELECT claimed, observed FROM station_genres WHERE station_id=?1 AND genre_id=?2",
                params![station, metal],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((claimed, observed), (0, 1), "heard, never claimed");
    }

    #[test]
    fn a_station_that_talks_is_revisited_before_one_that_never_has() {
        let mut conn = open_memory().unwrap();
        let station = |uuid: &str, name: &str| RbStation {
            stationuuid: uuid.into(),
            name: name.into(),
            url: format!("http://{uuid}/s"),
            tags: "jazz".into(),
            lastcheckok: 1,
            ..Default::default()
        };
        upsert_stations(
            &mut conn,
            &[station("talks", "Announces"), station("mute", "Never Announces")],
        )
        .unwrap();
        // Both swept at the same moment; only one has ever produced a play.
        conn.execute_batch(
            "UPDATE stations SET swept_utc = '2026-08-01T00:00:00Z'; \
             INSERT INTO plays(station_id, raw_title, observed_utc) \
             SELECT id, 'A Band - A Song', '2026-08-01T00:00:00Z' \
             FROM stations WHERE uuid = 'talks';",
        )
        .unwrap();

        let order: Vec<String> = targets_for_sweep(&conn, 10)
            .unwrap()
            .into_iter()
            .map(|(_, name, _)| name)
            .collect();
        assert_eq!(
            order[0], "Announces",
            "a proven talker builds profiles; re-dialling silence builds nothing"
        );
        assert!(
            order.contains(&"Never Announces".to_string()),
            "delayed, never excluded — a silent station can start announcing"
        );
    }

    #[test]
    fn a_station_visited_in_silence_is_not_redialled_first() {
        let mut conn = open_memory().unwrap();
        let station = |uuid: &str, name: &str, votes: i64| RbStation {
            stationuuid: uuid.into(),
            name: name.into(),
            url: format!("http://{uuid}/s"),
            tags: "jazz".into(),
            votes,
            lastcheckok: 1,
            ..Default::default()
        };
        // The loud one sorts first by votes, so it is always visited first.
        upsert_stations(
            &mut conn,
            &[
                station("loud", "Popular But Silent", 90_000),
                station("quiet", "Never Visited", 10),
            ],
        )
        .unwrap();

        let order = |c: &Connection| -> Vec<String> {
            targets_for_sweep(c, 10)
                .unwrap()
                .into_iter()
                .map(|(_, name, _)| name)
                .collect()
        };
        assert_eq!(order(&conn)[0], "Popular But Silent", "votes decide first");

        // It is visited and announces nothing: no play row is written.
        let loud: i64 = conn
            .query_row("SELECT id FROM stations WHERE uuid='loud'", [], |r| r.get(0))
            .unwrap();
        record_visits(&mut conn, &[loud]).unwrap();
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM plays", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0,
            "silence writes no play, which is exactly why visits are tracked apart"
        );

        assert_eq!(
            order(&conn)[0],
            "Never Visited",
            "the silent station must not be redialled ahead of one never tried"
        );
    }

    #[test]
    fn the_sweep_skips_streams_we_confirmed_dead() {
        let mut conn = open_memory().unwrap();
        let station = |uuid: &str, name: &str| RbStation {
            stationuuid: uuid.into(),
            name: name.into(),
            url: format!("http://{uuid}/s"),
            tags: "jazz".into(),
            // The directory claims every station it serves is fine.
            lastcheckok: 1,
            ..Default::default()
        };
        upsert_stations(
            &mut conn,
            &[
                station("live", "Answers"),
                station("dead", "Does Not Answer"),
                station("fresh", "Never Checked"),
            ],
        )
        .unwrap();
        conn.execute_batch(
            "UPDATE stations SET health_fails=0, health_kind='ok' WHERE uuid='live'; \
             UPDATE stations SET health_fails=2, health_kind='unreachable' WHERE uuid='dead';",
        )
        .unwrap();

        let names: Vec<String> = targets_for_sweep(&conn, 10)
            .unwrap()
            .into_iter()
            .map(|(_, name, _)| name)
            .collect();
        assert!(names.contains(&"Answers".to_string()));
        assert!(
            names.contains(&"Never Checked".to_string()),
            "unchecked is not the same as dead"
        );
        assert!(
            !names.contains(&"Does Not Answer".to_string()),
            "our own two-strike verdict outranks the directory's claim"
        );
    }

    fn observation(station_id: i64, title: &str, artist: &str, at: &str) -> Observation {
        Observation {
            station_id,
            raw_title: title.into(),
            artist_name: Some(artist.into()),
            track_name: Some("Track".into()),
            observed_utc: at.into(),
        }
    }

    #[test]
    fn a_repeat_of_the_last_title_is_not_a_second_play() {
        let mut conn = setup();
        let first = vec![observation(1, "Tool - Schism", "Tool", "2026-08-04T10:00:00Z")];
        assert_eq!(record(&mut conn, &first).unwrap(), 1);
        // Same station still announcing the same thing on the next sweep.
        assert_eq!(record(&mut conn, &first).unwrap(), 0);
        // A different song is a new play.
        let second = vec![observation(1, "Tool - Vicarious", "Tool", "2026-08-04T10:05:00Z")];
        assert_eq!(record(&mut conn, &second).unwrap(), 1);
        // And the first song coming round again later is also a play.
        let third = vec![observation(1, "Tool - Schism", "Tool", "2026-08-04T11:00:00Z")];
        assert_eq!(record(&mut conn, &third).unwrap(), 1);
    }

    #[test]
    fn observed_genres_can_contradict_the_claimed_ones() {
        let mut conn = setup();
        record(
            &mut conn,
            &[
                observation(1, "Tool - Schism", "Tool", "2026-08-04T10:00:00Z"),
                observation(1, "Opeth - Ghost", "Opeth", "2026-08-04T10:04:00Z"),
            ],
        )
        .unwrap();

        // Stand in for the resolver: two prog-metal artists.
        for (name, key) in [("Tool", "tool"), ("Opeth", "opeth")] {
            conn.execute(
                "INSERT INTO artists (mbid, name, lookup_key, match_score, resolved_utc) \
                 VALUES (?1, ?2, ?3, 100, '2026-08-04T00:00:00Z')",
                params![format!("mbid-{key}"), name, key],
            )
            .unwrap();
            let artist_id = conn.last_insert_rowid();
            for (genre, weight) in [("progressive metal", 1.0), ("metal", 0.45)] {
                let gid: i64 = conn
                    .query_row("SELECT id FROM genres WHERE name = ?1", [genre], |r| r.get(0))
                    .unwrap();
                conn.execute(
                    "INSERT INTO artist_genres (artist_id, genre_id, weight) VALUES (?1, ?2, ?3)",
                    params![artist_id, gid, weight],
                )
                .unwrap();
            }
            conn.execute(
                "UPDATE plays SET artist_id = ?1 WHERE artist_name = ?2",
                params![artist_id, name],
            )
            .unwrap();
        }

        let profile = profile(&conn, 1).unwrap();
        assert_eq!(profile.plays, 2);
        assert_eq!(profile.identified, 2);
        // The station says it is news...
        assert_eq!(profile.claimed, ["news"]);
        // ...but it is heard playing progressive metal.
        assert_eq!(profile.observed[0].name, "progressive metal");
        assert!(profile.observed[0].share > profile.observed[1].share);
        assert!(!profile.observed.iter().any(|g| g.name == "news"));
        assert_eq!(profile.top_artists.len(), 2);
    }

    #[test]
    fn shares_sum_to_one_so_stations_stay_comparable() {
        let mut conn = setup();
        record(&mut conn, &[observation(1, "A - B", "A", "2026-08-04T10:00:00Z")]).unwrap();
        conn.execute(
            "INSERT INTO artists (mbid, name, lookup_key, match_score, resolved_utc) \
             VALUES ('m', 'A', 'a', 100, '2026-08-04T00:00:00Z')",
            [],
        )
        .unwrap();
        let artist_id = conn.last_insert_rowid();
        for genre in ["metal", "progressive metal"] {
            let gid: i64 = conn
                .query_row("SELECT id FROM genres WHERE name = ?1", [genre], |r| r.get(0))
                .unwrap();
            conn.execute(
                "INSERT INTO artist_genres (artist_id, genre_id, weight) VALUES (?1, ?2, 0.5)",
                params![artist_id, gid],
            )
            .unwrap();
        }
        conn.execute("UPDATE plays SET artist_id = ?1", [artist_id]).unwrap();
        let profile = profile(&conn, 1).unwrap();
        let sum: f64 = profile.observed.iter().map(|g| g.share).sum();
        assert!((sum - 1.0).abs() < 1e-9, "shares summed to {sum}");
    }

    #[test]
    fn a_station_with_no_plays_profiles_cleanly() {
        let conn = setup();
        let profile = profile(&conn, 1).unwrap();
        assert_eq!(profile.plays, 0);
        assert!(profile.observed.is_empty());
        assert_eq!(profile.claimed, ["news"], "claims still show");
    }
}
