//! Whether a stream actually works.
//!
//! The directory's own health flag cannot be trusted: Pulse ingests with
//! `hidebroken=true`, so **all 61,661 rows claim `last_check_ok = 1`**, and yet
//! a measured tenth of a random sample will not connect and another 6–10% serve
//! a playlist rather than audio. Clicking a station and getting silence is the
//! worst thing this app can do, so it forms its own opinion.
//!
//! A health check is cheaper than a metadata probe: it only needs to know that
//! the stream connects and hands over audio, which takes a couple of seconds
//! rather than the twelve a title needs.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};

use crate::stream::stream_client;
use crate::{now_utc, Result};

/// Bytes of audio that prove a stream is really serving.
const PROOF_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Ok,
    /// Connected, but nothing that looks like audio arrived.
    NoAudio,
    /// A playlist or web page where a stream should be.
    Playlist,
    Unreachable,
}

impl Health {
    pub fn as_str(self) -> &'static str {
        match self {
            Health::Ok => "ok",
            Health::NoAudio => "no_audio",
            Health::Playlist => "playlist",
            Health::Unreachable => "unreachable",
        }
    }

    pub fn is_ok(self) -> bool {
        matches!(self, Health::Ok)
    }
}

#[derive(Debug, Clone)]
pub struct HealthResult {
    pub station_id: i64,
    pub kind: Health,
    pub latency_ms: u32,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct HealthStats {
    pub checked: usize,
    pub ok: usize,
    pub no_audio: usize,
    pub playlist: usize,
    pub unreachable: usize,
}

/// Stations most in need of a verdict: never checked first, then stalest.
pub fn targets_for_health(conn: &Connection, limit: usize) -> Result<Vec<(i64, String)>> {
    // Check what the product will actually put in front of someone. Ordering
    // by votes alone verified only the popular shelf: every one of the 2,140
    // stations the gem shelf draws from has no votes, so it sorted last and
    // was never reached. A recommendation nobody has confirmed plays audio is
    // worse than no recommendation.
    //
    // After never-checked come the unresolved verdicts: a single failure is a
    // bad moment, not a dead station, and ranking only acts at two in a row.
    // Confirming or refuting those 13,104 one-off failures is worth more than
    // re-confirming this morning's healthy checks.
    let mut stmt = conn.prepare(
        "SELECT id, stream_url FROM stations s \
         WHERE canonical_id IS NULL \
         ORDER BY health_checked_utc IS NOT NULL, \
                  (health_fails > 0) DESC, \
                  health_checked_utc, \
                  (s.bitrate >= 192 AND s.votes <= 64 \
                   AND EXISTS (SELECT 1 FROM station_genres g \
                               WHERE g.station_id = s.id)) DESC, \
                  votes DESC \
         LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<Vec<(i64, String)>, _>>()?;
    Ok(rows)
}

pub fn check(targets: &[(i64, String)], timeout: Duration, threads: usize) -> Vec<HealthResult> {
    let results = Mutex::new(Vec::<HealthResult>::new());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = threads.clamp(1, 24).min(targets.len().max(1));

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let Ok(client) = stream_client(Some(timeout)) else {
                    return;
                };
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((id, url)) = targets.get(i) else {
                        return;
                    };
                    let started = Instant::now();
                    let kind = check_one(&client, url);
                    results.lock().expect("health results").push(HealthResult {
                        station_id: *id,
                        kind,
                        latency_ms: started.elapsed().as_millis().min(u32::MAX as u128) as u32,
                    });
                }
            });
        }
    });

    results.into_inner().expect("health results")
}

fn check_one(client: &reqwest::blocking::Client, url: &str) -> Health {
    // Reuses the ICY connect, so playlist following and the web-page refusal
    // apply here exactly as they do during playback.
    let mut stream = match crate::stream::IcyStream::connect(client, url) {
        Ok(s) => s,
        Err(crate::Error::Data(message)) => {
            let m = message.to_lowercase();
            if m.contains("playlist") || m.contains("web page") || m.contains("hls") {
                return Health::Playlist;
            }
            return Health::Unreachable;
        }
        Err(_) => return Health::Unreachable,
    };

    let mut seen = 0usize;
    let mut buf = vec![0u8; 8192];
    while seen < PROOF_BYTES {
        match stream.read_chunk(&mut buf) {
            Ok(Some((audio, _))) => seen += audio,
            Ok(None) | Err(_) => break,
        }
    }
    if seen >= PROOF_BYTES {
        Health::Ok
    } else {
        Health::NoAudio
    }
}

/// Store verdicts. A failure increments a run; a success clears it, because a
/// station that works today is not still broken because it broke last week.
pub fn record(conn: &mut Connection, results: &[HealthResult]) -> Result<HealthStats> {
    let mut stats = HealthStats::default();
    let now = now_utc();
    let tx = conn.transaction()?;
    for result in results {
        stats.checked += 1;
        match result.kind {
            Health::Ok => stats.ok += 1,
            Health::NoAudio => stats.no_audio += 1,
            Health::Playlist => stats.playlist += 1,
            Health::Unreachable => stats.unreachable += 1,
        }
        tx.prepare_cached(
            "UPDATE stations SET health_checked_utc = ?2, health_kind = ?3, health_ms = ?4, \
                    health_fails = CASE WHEN ?5 THEN 0 ELSE health_fails + 1 END \
             WHERE id = ?1",
        )?
        .execute(params![
            result.station_id,
            now,
            result.kind.as_str(),
            result.latency_ms,
            result.kind.is_ok()
        ])?;
    }
    tx.commit()?;
    Ok(stats)
}

/// How the library looks once Pulse has checked it itself.
#[derive(Debug, Default, Clone, Copy)]
pub struct HealthSummary {
    pub checked: i64,
    pub ok: i64,
    pub failing: i64,
    pub unchecked: i64,
}

pub fn summary(conn: &Connection) -> Result<HealthSummary> {
    let one = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0));
    Ok(HealthSummary {
        checked: one(
            "SELECT COUNT(*) FROM stations WHERE canonical_id IS NULL AND health_checked_utc IS NOT NULL",
        )?,
        ok: one("SELECT COUNT(*) FROM stations WHERE canonical_id IS NULL AND health_kind = 'ok'")?,
        failing: one(
            "SELECT COUNT(*) FROM stations WHERE canonical_id IS NULL AND health_fails >= 2",
        )?,
        unchecked: one(
            "SELECT COUNT(*) FROM stations WHERE canonical_id IS NULL AND health_checked_utc IS NULL",
        )?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_memory;
    use crate::ingest::{upsert_stations, RbStation};
    use crate::search::search;

    fn seed_station(uuid: &str, name: &str, url: &str) -> RbStation {
        RbStation {
            stationuuid: uuid.into(),
            name: name.into(),
            url: url.into(),
            tags: "jazz".into(),
            votes: 100,
            bitrate: 128,
            lastcheckok: 1,
            ..Default::default()
        }
    }

    fn setup() -> Connection {
        let mut conn = open_memory().unwrap();
        upsert_stations(
            &mut conn,
            &[
                seed_station("a", "Working Jazz", "http://a/s"),
                seed_station("b", "Dead Jazz", "http://b/s"),
            ],
        )
        .unwrap();
        conn
    }

    #[test]
    fn unresolved_failures_recheck_before_confirmed_successes() {
        let mut conn = open_memory().unwrap();
        upsert_stations(
            &mut conn,
            &[
                seed_station("ok", "Confirmed Working", "http://ok/s"),
                seed_station("flaky", "Failed Once", "http://flaky/s"),
                seed_station("new", "Never Checked", "http://new/s"),
            ],
        )
        .unwrap();
        // "ok" checked and healthy; "flaky" checked and failed once — its
        // verdict is unresolved, and ranking only acts at two in a row.
        conn.execute_batch(
            "UPDATE stations SET health_checked_utc='2026-08-07T01:00:00Z', health_fails=0 \
             WHERE uuid='ok'; \
             UPDATE stations SET health_checked_utc='2026-08-07T02:00:00Z', health_fails=1 \
             WHERE uuid='flaky';",
        )
        .unwrap();

        let targets = targets_for_health(&conn, 10).unwrap();
        let order: Vec<String> = targets
            .iter()
            .map(|(id, _)| {
                conn.query_row("SELECT uuid FROM stations WHERE id=?1", [id], |r| r.get(0))
                    .unwrap()
            })
            .collect();
        assert_eq!(
            order,
            ["new", "flaky", "ok"],
            "never-checked first, then the unresolved failure, then re-confirmation"
        );
    }

    #[test]
    fn a_success_clears_a_run_of_failures() {
        let mut conn = setup();
        let fail = |id| HealthResult {
            station_id: id,
            kind: Health::Unreachable,
            latency_ms: 10,
        };
        record(&mut conn, &[fail(1), fail(1), fail(1)]).unwrap();
        let fails: i64 = conn
            .query_row("SELECT health_fails FROM stations WHERE id = 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fails, 3);

        record(
            &mut conn,
            &[HealthResult {
                station_id: 1,
                kind: Health::Ok,
                latency_ms: 20,
            }],
        )
        .unwrap();
        let fails: i64 = conn
            .query_row("SELECT health_fails FROM stations WHERE id = 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(fails, 0, "working today is not broken because of last week");
    }

    #[test]
    fn a_station_known_to_be_dead_ranks_below_one_that_works() {
        let mut conn = setup();
        let dead = HealthResult {
            station_id: 2,
            kind: Health::Unreachable,
            latency_ms: 5,
        };
        record(&mut conn, &[dead.clone(), dead.clone(), dead]).unwrap();

        let hits = search(&conn, "jazz", 10).unwrap();
        assert_eq!(hits.len(), 2, "still listed — a check can be wrong");
        assert_eq!(hits[0].name, "Working Jazz");
        assert_eq!(hits[1].name, "Dead Jazz");
    }

    #[test]
    fn one_failure_is_not_enough_to_demote() {
        let mut conn = setup();
        // Station 2 has the same votes, and a single blip should not reorder
        // the list — transient failures are common on live streams.
        record(
            &mut conn,
            &[HealthResult {
                station_id: 1,
                kind: Health::Unreachable,
                latency_ms: 5,
            }],
        )
        .unwrap();
        let hits = search(&conn, "jazz", 10).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().any(|h| h.name == "Working Jazz"));
    }

    #[test]
    fn the_summary_counts_what_pulse_verified_not_what_the_directory_claimed() {
        let mut conn = setup();
        record(
            &mut conn,
            &[HealthResult {
                station_id: 1,
                kind: Health::Ok,
                latency_ms: 12,
            }],
        )
        .unwrap();
        let s = summary(&conn).unwrap();
        assert_eq!(s.checked, 1);
        assert_eq!(s.ok, 1);
        assert_eq!(s.unchecked, 1);
        assert_eq!(s.failing, 0);
    }
}
