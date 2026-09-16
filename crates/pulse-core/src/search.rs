//! Search v2: genre-aware. A query that names a genre searches the taxonomy
//! subtree — "metal" finds atmospheric black metal stations that never say
//! "metal" in their name — and anything else falls back to FTS5 text matching.
//!
//! Both paths produce one comparable score (lower is better) so results merge
//! into a single ranked list, and every hit records why it matched.

use std::collections::HashMap;

use rusqlite::Connection;

use crate::taxonomy::{resolve_genre, SUBTREE_CTE};
use crate::Result;

#[derive(Debug, Clone)]
pub struct Hit {
    pub id: i64,
    pub uuid: String,
    pub name: String,
    pub country_code: Option<String>,
    pub codec: Option<String>,
    pub bitrate: Option<i64>,
    pub tags: Vec<String>,
    pub votes: i64,
    pub clicks: i64,
    /// The genre this station matched through, if the query named one.
    pub matched_genre: Option<String>,
    /// True when the station never claimed this genre and Pulse only knows it
    /// from what the station was heard playing.
    pub observed_only: bool,
    /// True when the station carries the queried genre itself rather than a
    /// descendant of it.
    pub genre_exact: bool,
    /// Pulse has failed to reach this stream more than once. Shown rather than
    /// hidden: the user asked for it, and a check can be wrong.
    pub unreachable: bool,
    /// Lower is better (bm25 convention).
    pub score: f64,
}

/// How many candidates each path pulls before merging and truncating.
const CANDIDATE_POOL: usize = 200;
/// Genre matches are evidence about what a station *plays*; text matches are
/// evidence about how it spells its name. bm25 scores land around -1..-20, so
/// these offsets put any genre match above any text match, deliberately.
const GENRE_EXACT_BASE: f64 = -50.0;
const GENRE_DESCENDANT_BASE: f64 = -40.0;
/// A station claiming one genre is telling you what it plays; a station
/// claiming twenty is telling you nothing. Weighted to trade off against
/// popularity, so a dedicated small station beats a well-listened tag-spammer.
const TAG_SPAM_WEIGHT: f64 = 3.0;
/// Applied once a station has failed a health check **twice running**. Single
/// failures are common on live streams and mean nothing. Deliberately a
/// demotion and not a filter: a check can be wrong, and a station the user
/// asked for by name should still be findable even if Pulse could not reach it.
const UNHEALTHY_PENALTY: f64 = 6.0;
pub(crate) const UNHEALTHY_AFTER: i64 = 2;
/// Applied when Pulse knows a genre only from what it heard. The thesis is
/// that plays beat tags, and it holds — but only with enough plays behind it.
/// Today every station has one logged song, and one song is weaker evidence
/// than a stated identity, so a heard-only match sits just below a claimed
/// one rather than above it. Revisit once profiles carry many plays: the
/// honest rule is to weight observed evidence by how much of it there is.
const HEARD_ONLY_PENALTY: f64 = 2.0;

/// The heard-only penalty, weighted by how much listening stands behind it.
///
/// The flat 2.0 was right while every station held one or two identified
/// plays: one song is weaker evidence than a stated identity, so a heard-only
/// match sat just below a claimed one. Depth sweeps changed the data — counts
/// now run 1 (30%), 2 (28%), 3 (24%), 4 (15%), 5 (3%) — and a constant can no
/// longer be honest across that range.
///
/// `2.0 / sqrt(n)`: one identified play keeps the full penalty, four halves
/// it, five brings it to 0.89. It never reaches zero, so a heard-only match
/// still never outranks an otherwise identical claimed one — being heard is
/// not yet *better* than saying so, and asserting that would outrun the data.
/// What changes is that the gap narrows until real signals — popularity,
/// health, tag spam — decide between them, which is the intent.
fn heard_only_penalty(identified: i64) -> f64 {
    HEARD_ONLY_PENALTY / (identified.max(1) as f64).sqrt()
}

fn health_penalty(fails: i64) -> f64 {
    if fails >= UNHEALTHY_AFTER {
        UNHEALTHY_PENALTY
    } else {
        0.0
    }
}

pub fn search(conn: &Connection, query: &str, limit: usize) -> Result<Vec<Hit>> {
    let pool = CANDIDATE_POOL.max(limit);
    let mut merged: HashMap<i64, Hit> = HashMap::new();

    if let Some((genre_id, genre_name)) = resolve_genre(conn, query)? {
        for hit in genre_hits(conn, genre_id, &genre_name, pool)? {
            merged.insert(hit.id, hit);
        }
    }
    for hit in fts_hits(conn, query, pool)? {
        merged.entry(hit.id).or_insert(hit);
    }

    let mut hits: Vec<Hit> = merged.into_values().collect();
    // uuid breaks ties so equal-scoring results keep a stable order.
    hits.sort_by(|a, b| a.score.total_cmp(&b.score).then_with(|| a.uuid.cmp(&b.uuid)));
    hits.truncate(limit);
    attach_tags(conn, &mut hits)?;
    Ok(hits)
}

fn genre_hits(
    conn: &Connection,
    genre_id: i64,
    genre_name: &str,
    pool: usize,
) -> Result<Vec<Hit>> {
    let sql = format!(
        "{SUBTREE_CTE} \
         SELECT s.id, s.uuid, s.name, s.country_code, s.codec, s.bitrate, s.votes, \
                s.click_count, MAX(sg.genre_id = ?1) AS exact, MIN(g.name) AS via, \
                (SELECT COUNT(*) FROM station_genres x \
                  WHERE x.station_id = s.id AND x.claimed = 1) AS claimed, \
                s.health_fails, MAX(sg.claimed) AS says_so, \
                (SELECT COUNT(DISTINCT p.artist_id) FROM plays p \
                  WHERE p.station_id = s.id AND p.artist_id IS NOT NULL) AS heard \
         FROM subtree \
         JOIN station_genres sg ON sg.genre_id = subtree.id \
         JOIN stations s ON s.id = sg.station_id \
         JOIN genres g ON g.id = sg.genre_id \
         WHERE s.canonical_id IS NULL \
         GROUP BY s.id \
         ORDER BY exact DESC, s.click_count DESC, s.votes DESC \
         LIMIT ?2"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(
        rusqlite::params![genre_id, pool as i64],
        |r| {
            let votes: i64 = r.get(6)?;
            let clicks: i64 = r.get(7)?;
            let exact: bool = r.get::<_, i64>(8)? == 1;
            let via: String = r.get(9)?;
            let claimed: i64 = r.get(10)?;
            let fails: i64 = r.get(11)?;
            // Heard-only matches must say so: "plays Jazz" and "was heard
            // playing Jazz" are different claims and the weaker one is the
            // one Pulse derived itself.
            let says_so: i64 = r.get(12)?;
            let heard: i64 = r.get(13)?;
            let base = if exact {
                GENRE_EXACT_BASE
            } else {
                GENRE_DESCENDANT_BASE
            };
            let base = base
                + TAG_SPAM_WEIGHT * (claimed.max(1) as f64).ln()
                + health_penalty(fails)
                + if says_so == 0 {
                    heard_only_penalty(heard)
                } else {
                    0.0
                };
            Ok(Hit {
                id: r.get(0)?,
                uuid: r.get(1)?,
                name: r.get(2)?,
                country_code: r.get(3)?,
                codec: r.get(4)?,
                bitrate: r.get(5)?,
                tags: Vec::new(),
                votes,
                clicks,
                matched_genre: Some(if exact { genre_name.to_string() } else { via }),
                genre_exact: exact,
                observed_only: says_so == 0,
                unreachable: fails >= UNHEALTHY_AFTER,
                score: base - popularity(clicks, votes),
            })
        },
    )?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

fn fts_hits(conn: &Connection, query: &str, pool: usize) -> Result<Vec<Hit>> {
    let Some(match_expr) = build_match(query) else {
        return Ok(Vec::new());
    };
    let mut stmt = conn.prepare_cached(
        "SELECT s.id, s.uuid, s.name, s.country_code, s.codec, s.bitrate, s.votes, \
                s.click_count, bm25(station_fts, 10.0, 6.0, 3.0, 2.0) AS relevance, \
                s.health_fails \
         FROM station_fts \
         JOIN stations s ON s.id = station_fts.rowid \
         WHERE station_fts MATCH ?1 \
         ORDER BY relevance \
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(rusqlite::params![match_expr, pool as i64], |r| {
        let votes: i64 = r.get(6)?;
        let clicks: i64 = r.get(7)?;
        let relevance: f64 = r.get(8)?;
        let fails: i64 = r.get(9)?;
        Ok(Hit {
            id: r.get(0)?,
            uuid: r.get(1)?,
            name: r.get(2)?,
            country_code: r.get(3)?,
            codec: r.get(4)?,
            bitrate: r.get(5)?,
            tags: Vec::new(),
            votes,
            clicks,
            matched_genre: None,
            genre_exact: false,
            observed_only: false,
            unreachable: fails >= UNHEALTHY_AFTER,
            score: relevance - popularity(clicks, votes) + health_penalty(fails),
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Log-damped so a station with 10 000 clicks outranks one with 100, without
/// letting popularity bury a better match.
fn popularity(clicks: i64, votes: i64) -> f64 {
    0.4 * (1.0 + clicks.max(0) as f64).ln() + 0.25 * (1.0 + votes.max(0) as f64).ln()
}

fn attach_tags(conn: &Connection, hits: &mut [Hit]) -> Result<()> {
    let mut stmt = conn.prepare_cached(
        "SELECT t.name FROM station_tags st \
         JOIN tags t ON t.id = st.tag_id \
         WHERE st.station_id = ?1 ORDER BY t.name",
    )?;
    for hit in hits {
        hit.tags = stmt
            .query_map([hit.id], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
    }
    Ok(())
}

/// Excellent stations almost nobody listens to.
///
/// Only possible now that the library knows three things it did not before:
/// which records are duplicates, which streams actually work, and which
/// stations have a genre at all. Without those this returns dead links and
/// the same station five times.
///
/// A gem is deliberately *not* just "unpopular": obscurity alone is easy to
/// find and worth nothing. It has to be high fidelity, classified, reachable,
/// and only then overlooked.
pub fn hidden_gems(conn: &Connection, genre: Option<&str>, limit: usize) -> Result<Vec<Hit>> {
    /// The median vote count among stations that clear the fidelity bar. A
    /// looser ceiling was letting Radio Paradise — the best-known station on
    /// the internet — sit in a shelf headed "Hidden Gems".
    const MAX_VOTES: i64 = 64;
    /// Below this, "high fidelity" is not the word.
    const MIN_BITRATE: i64 = 192;

    let genre_id = match genre {
        Some(name) => match resolve_genre(conn, name)? {
            Some((id, _)) => Some(id),
            None => return Ok(Vec::new()),
        },
        None => None,
    };

    // The subtree filter is applied only when a genre was asked for; the CTE
    // is harmless otherwise because the join is skipped.
    //
    // The final term rotates the shelf by day. Nearly every gem has no votes
    // and the same 320k bitrate, so without it the tie-break fell through to
    // insertion order and the shelf showed the same six stations forever —
    // stable within a day so browsing never reshuffles under you, different
    // tomorrow so there is a reason to come back.
    let sql = format!(
        "{SUBTREE_CTE} \
         SELECT s.id, s.uuid, s.name, s.country_code, s.codec, s.bitrate, s.votes, \
                s.click_count, s.health_kind \
         FROM stations s \
         WHERE s.canonical_id IS NULL \
           AND s.bitrate >= {MIN_BITRATE} \
           AND s.votes <= {MAX_VOTES} \
           AND s.health_fails < {UNHEALTHY_AFTER} \
           AND EXISTS (SELECT 1 FROM station_genres g WHERE g.station_id = s.id) \
           AND (?1 = 0 OR EXISTS (SELECT 1 FROM station_genres g \
                                  JOIN subtree ON subtree.id = g.genre_id \
                                  WHERE g.station_id = s.id)) \
         ORDER BY (s.health_kind = 'ok') DESC, s.votes ASC, s.bitrate DESC, \
                  (s.id * (1 + CAST(strftime('%j', 'now') AS INTEGER))) % 9973 \
         LIMIT ?2"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut hits: Vec<Hit> = stmt
        .query_map(
            rusqlite::params![genre_id.unwrap_or(0), limit as i64],
            |r| {
                let verified: Option<String> = r.get(8)?;
                Ok(Hit {
                    id: r.get(0)?,
                    uuid: r.get(1)?,
                    name: r.get(2)?,
                    country_code: r.get(3)?,
                    codec: r.get(4)?,
                    bitrate: r.get(5)?,
                    tags: Vec::new(),
                    votes: r.get(6)?,
                    clicks: r.get(7)?,
                    // The explanation a gem carries is why it counts as one.
                    matched_genre: verified
                        .as_deref()
                        .filter(|k| *k == "ok")
                        .map(|_| "verified working".to_string()),
                    genre_exact: false,
                    observed_only: false,
                    unreachable: false,
                    score: 0.0,
                })
            },
        )?
        .collect::<std::result::Result<_, _>>()?;
    attach_tags(conn, &mut hits)?;
    Ok(hits)
}

/// User text -> FTS5 match expression: each term quoted and prefix-starred,
/// implicit AND between terms, everything non-alphanumeric stripped so user
/// input can never be parsed as FTS5 syntax.
fn build_match(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| t.chars().filter(|c| c.is_alphanumeric()).collect::<String>())
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\"*"))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_memory;
    use crate::ingest::{upsert_stations, RbStation};
    use crate::taxonomy::{load_seed, map_station_tags, TaxonomySeed};

    fn taxonomy() -> TaxonomySeed {
        TaxonomySeed {
            source: "test".into(),
            generated_utc: "2026-08-03T00:00:00Z".into(),
            genres: vec![
                "metal".into(),
                "black metal".into(),
                "doom metal".into(),
                "jazz".into(),
            ],
            edges: vec![
                ("black metal".into(), "metal".into()),
                ("doom metal".into(), "metal".into()),
            ],
            aliases: vec![],
        }
    }

    fn station(uuid: &str, name: &str, tags: &str, clicks: i64) -> RbStation {
        RbStation {
            stationuuid: uuid.into(),
            name: name.into(),
            url: "http://example.com/stream".into(),
            tags: tags.into(),
            lastcheckok: 1,
            clickcount: clicks,
            ..Default::default()
        }
    }

    fn fixture(stations: &[RbStation]) -> rusqlite::Connection {
        let mut conn = open_memory().unwrap();
        load_seed(&mut conn, &taxonomy()).unwrap();
        upsert_stations(&mut conn, stations).unwrap();
        map_station_tags(&mut conn).unwrap();
        conn
    }

    #[test]
    fn a_genre_query_finds_stations_that_never_say_the_word() {
        let conn = fixture(&[
            station("u1", "Cavernous Transmissions", "black metal", 5),
            station("u2", "Unrelated Talk", "news", 900),
        ]);
        let hits = search(&conn, "metal", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "Cavernous Transmissions");
        assert_eq!(hits[0].matched_genre.as_deref(), Some("black metal"));
        assert!(!hits[0].genre_exact, "matched through a descendant");
    }

    #[test]
    fn a_genre_only_heard_is_findable_but_ranks_below_a_stated_one() {
        let conn = fixture(&[
            station("u-says", "Says It Plays Jazz", "jazz", 5),
            // Claims nothing useful; Pulse heard it play a jazz record.
            station("u-heard", "Heard Playing Jazz", "news", 5),
        ]);
        let heard: i64 = conn
            .query_row("SELECT id FROM stations WHERE uuid = 'u-heard'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let jazz: i64 = conn
            .query_row("SELECT id FROM genres WHERE name = 'jazz'", [], |r| r.get(0))
            .unwrap();
        conn.execute(
            "INSERT INTO station_genres(station_id, genre_id, claimed, observed) \
             VALUES (?1, ?2, 0, 1)",
            rusqlite::params![heard, jazz],
        )
        .unwrap();

        let hits = search(&conn, "jazz", 10).unwrap();
        let names: Vec<&str> = hits.iter().map(|h| h.name.as_str()).collect();
        assert!(
            names.contains(&"Heard Playing Jazz"),
            "being heard playing it must make it findable: {names:?}"
        );
        assert_eq!(
            names[0], "Says It Plays Jazz",
            "one song is weaker evidence than a stated identity"
        );
        let heard_hit = hits.iter().find(|h| h.name == "Heard Playing Jazz").unwrap();
        assert!(heard_hit.observed_only, "and it must say which it is");
    }

    /// Between two stations Pulse only ever *heard* playing jazz, the one it
    /// heard more of ranks first. Before the weighting both carried a flat
    /// 2.0 and nothing separated them.
    ///
    /// Popularity is held equal on purpose. The penalty spans 2.0 at most and
    /// popularity spans 3.5, so evidence is not meant to overcome a large
    /// popularity gap — an earlier version of this test asserted that it
    /// would, and the failure was the assertion's, not the ranking's.
    #[test]
    fn more_listening_behind_a_heard_genre_ranks_it_higher() {
        let conn = fixture(&[
            station("u-thin", "Thin Evidence FM", "news", 5),
            station("u-deep", "Deep Evidence FM", "news", 5),
        ]);
        let jazz: i64 = conn
            .query_row("SELECT id FROM genres WHERE name = 'jazz'", [], |r| r.get(0))
            .unwrap();
        let id_of = |uuid: &str| -> i64 {
            conn.query_row(
                "SELECT id FROM stations WHERE uuid = ?1",
                [uuid],
                |r| r.get(0),
            )
            .unwrap()
        };
        for uuid in ["u-thin", "u-deep"] {
            conn.execute(
                "INSERT INTO station_genres(station_id, genre_id, claimed, observed) \
                 VALUES (?1, ?2, 0, 1)",
                rusqlite::params![id_of(uuid), jazz],
            )
            .unwrap();
        }
        // One identified artist behind the thin one, four behind the deep one.
        for n in 0..4 {
            conn.execute(
                "INSERT INTO artists(id, name, lookup_key, match_score, resolved_utc) \
                 VALUES (?1, ?2, ?3, 100, '2026-08-14T00:00:00Z')",
                rusqlite::params![n + 1, format!("Artist {n}"), format!("artist {n}")],
            )
            .unwrap();
        }
        let play = |station: i64, artist: i64| {
            conn.execute(
                "INSERT INTO plays(station_id, raw_title, artist_id, observed_utc) \
                 VALUES (?1, 'x - y', ?2, '2026-08-14T00:00:00Z')",
                rusqlite::params![station, artist],
            )
            .unwrap();
        };
        play(id_of("u-thin"), 1);
        for artist in 1..=4 {
            play(id_of("u-deep"), artist);
        }

        let hits = search(&conn, "jazz", 10).unwrap();
        let names: Vec<&str> = hits.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(
            names[0], "Deep Evidence FM",
            "four identified plays must outweigh one: {names:?}"
        );
    }

    #[test]
    fn the_heard_only_penalty_decays_but_never_inverts() {
        assert_eq!(heard_only_penalty(0), HEARD_ONLY_PENALTY, "no evidence, full penalty");
        assert_eq!(heard_only_penalty(1), HEARD_ONLY_PENALTY);
        assert!(heard_only_penalty(4) < heard_only_penalty(1));
        assert!(heard_only_penalty(9) < heard_only_penalty(4));
        // Never zero or below: being heard is not yet better than saying so.
        assert!(heard_only_penalty(10_000) > 0.0);
    }

    #[test]
    fn genre_evidence_outranks_a_name_that_merely_contains_the_word() {
        let conn = fixture(&[
            // Tagged black metal but the name says nothing.
            station("u-real", "Kaldrsteinn", "black metal", 1),
            // Says "Black" in the name, plays doom — the Black Sabbath case.
            station("u-name", "Black Sabbath Tribute", "doom metal", 4000),
        ]);
        let hits = search(&conn, "black metal", 10).unwrap();
        assert_eq!(hits[0].uuid, "u-real");
        assert_eq!(hits[0].matched_genre.as_deref(), Some("black metal"));
        assert_eq!(hits[1].uuid, "u-name");
        assert!(hits[1].matched_genre.is_none(), "matched on text, not genre");
    }

    #[test]
    fn claiming_every_genre_is_weaker_evidence_than_claiming_one() {
        let conn = fixture(&[
            station("u-focused", "Kaldrsteinn", "black metal", 1),
            station(
                "u-spam",
                "100 Greatest Everything",
                "black metal,doom metal,jazz,metal",
                4000,
            ),
        ]);
        let hits = search(&conn, "black metal", 10).unwrap();
        assert_eq!(
            hits[0].uuid, "u-focused",
            "a 4000-click tag-spammer must not outrank a dedicated station"
        );
    }

    #[test]
    fn popularity_still_orders_equally_specific_stations() {
        let conn = fixture(&[
            station("u-quiet", "Quiet Metal", "black metal", 1),
            station("u-busy", "Busy Metal", "black metal", 5000),
        ]);
        let hits = search(&conn, "black metal", 10).unwrap();
        assert_eq!(hits[0].uuid, "u-busy");
    }

    #[test]
    fn a_gem_is_good_and_overlooked_not_merely_obscure() {
        let mut conn = open_memory().unwrap();
        load_seed(&mut conn, &taxonomy()).unwrap();
        let make = |uuid: &str, name: &str, bitrate: i64, votes: i64, tags: &str| RbStation {
            stationuuid: uuid.into(),
            name: name.into(),
            url: format!("http://{uuid}/s"),
            tags: tags.into(),
            bitrate,
            votes,
            lastcheckok: 1,
            ..Default::default()
        };
        let rows = vec![
            make("gem", "Quiet Excellence", 320, 12, "black metal"),
            make("loud", "Everyone Knows This", 320, 90_000, "black metal"),
            make("thin", "Low Fidelity Obscurity", 64, 3, "black metal"),
            make("bare", "No Genre At All", 320, 4, ""),
        ];
        upsert_stations(&mut conn, &rows).unwrap();
        map_station_tags(&mut conn).unwrap();

        let gems = hidden_gems(&conn, None, 10).unwrap();
        let names: Vec<&str> = gems.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["Quiet Excellence"]);
        assert!(!names.contains(&"Everyone Knows This"), "popular is not a gem");
        assert!(!names.contains(&"Low Fidelity Obscurity"), "obscure is not enough");
        assert!(!names.contains(&"No Genre At All"), "unclassified is not findable");
    }

    #[test]
    fn among_gems_obscurity_outranks_fidelity() {
        let mut conn = open_memory().unwrap();
        load_seed(&mut conn, &taxonomy()).unwrap();
        let make = |uuid: &str, name: &str, bitrate: i64, votes: i64| RbStation {
            stationuuid: uuid.into(),
            name: name.into(),
            url: format!("http://{uuid}/s"),
            tags: "black metal".into(),
            bitrate,
            votes,
            lastcheckok: 1,
            ..Default::default()
        };
        // Both clear the fidelity bar, so the shelf is about who needs finding.
        // Sorting by bitrate first put lossless household names at the top.
        let rows = vec![
            make("known", "Well Regarded Lossless", 1411, 60),
            make("unknown", "Nobody Has Heard This", 192, 2),
        ];
        upsert_stations(&mut conn, &rows).unwrap();
        map_station_tags(&mut conn).unwrap();

        let gems = hidden_gems(&conn, None, 10).unwrap();
        let names: Vec<&str> = gems.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["Nobody Has Heard This", "Well Regarded Lossless"]);
    }

    #[test]
    fn a_gem_search_can_be_narrowed_to_a_genre_subtree() {
        let mut conn = open_memory().unwrap();
        load_seed(&mut conn, &taxonomy()).unwrap();
        let make = |uuid: &str, name: &str, tags: &str| RbStation {
            stationuuid: uuid.into(),
            name: name.into(),
            url: format!("http://{uuid}/s"),
            tags: tags.into(),
            bitrate: 320,
            votes: 5,
            lastcheckok: 1,
            ..Default::default()
        };
        upsert_stations(
            &mut conn,
            &[
                make("m", "Buried Metal", "black metal"),
                make("j", "Buried Jazz", "jazz"),
            ],
        )
        .unwrap();
        map_station_tags(&mut conn).unwrap();

        let metal = hidden_gems(&conn, Some("metal"), 10).unwrap();
        assert_eq!(metal.len(), 1);
        assert_eq!(metal[0].name, "Buried Metal", "reached via the subtree");
        assert_eq!(hidden_gems(&conn, Some("nonsense"), 10).unwrap().len(), 0);
    }

    #[test]
    fn a_stream_known_to_be_dead_is_never_offered_as_a_gem() {
        let mut conn = open_memory().unwrap();
        load_seed(&mut conn, &taxonomy()).unwrap();
        upsert_stations(
            &mut conn,
            &[RbStation {
                stationuuid: "d".into(),
                name: "Dead Gem".into(),
                url: "http://d/s".into(),
                tags: "black metal".into(),
                bitrate: 320,
                votes: 5,
                lastcheckok: 1,
                ..Default::default()
            }],
        )
        .unwrap();
        map_station_tags(&mut conn).unwrap();
        assert_eq!(hidden_gems(&conn, None, 10).unwrap().len(), 1);

        conn.execute("UPDATE stations SET health_fails = 3", []).unwrap();
        assert!(
            hidden_gems(&conn, None, 10).unwrap().is_empty(),
            "recommending a station we know is dead is worse than recommending nothing"
        );
    }

    #[test]
    fn non_genre_queries_still_fall_back_to_text() {
        let conn = fixture(&[station("u1", "Underground Techno Bunker", "news", 5)]);
        let hits = search(&conn, "underground techno", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].matched_genre.is_none());
    }

    #[test]
    fn match_expr_quotes_and_prefixes_terms() {
        assert_eq!(build_match("jazz"), Some("\"jazz\"*".into()));
        assert_eq!(
            build_match("classic rock"),
            Some("\"classic\"* \"rock\"*".into())
        );
    }

    #[test]
    fn match_expr_strips_fts_syntax() {
        assert_eq!(build_match("jazz\" OR (1)"), Some("\"jazz\"* \"OR\"* \"1\"*".into()));
        assert_eq!(build_match("!!! ---"), None);
        assert_eq!(build_match(""), None);
    }

    #[test]
    fn match_expr_keeps_unicode() {
        assert_eq!(build_match("日本 ジャズ"), Some("\"日本\"* \"ジャズ\"*".into()));
    }
}
