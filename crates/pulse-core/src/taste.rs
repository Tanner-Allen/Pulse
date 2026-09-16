//! What the listener actually likes, as a point in the genre graph.
//!
//! Pulse already knows how to turn an artist into a weighted genre vector and
//! match stations against it (`artist.rs`). A listener is the same shape of
//! problem with a different source of weight: instead of MusicBrainz tag
//! counts, the evidence is favourites and dwell time. Building the taste
//! profile in the same space means recommendation is the machinery that
//! already works, pointed at a different vector.
//!
//! Dwell time is the load-bearing signal. Favourites are deliberate and
//! therefore rare — a profile built on them alone stays empty for weeks. What
//! someone plays, and how long they stay, accumulates from the first session.

use std::collections::HashMap;

use rusqlite::Connection;

use crate::taxonomy::{ancestors_with_depth, is_umbrella_genre};
use crate::{now_utc, Result};

/// Matches `artist.rs`: a parent genre is real but weaker evidence.
const ANCESTOR_DECAY: f64 = 0.45;
/// Below this a visit is a rejection. Tuning away is the most common thing
/// anyone does with radio, and counting it as interest poisons the profile.
const SKIP_SECONDS: i64 = 30;
/// Past half an hour, more time is not more preference — it is a stream left
/// running. The curve flattens rather than letting one long session decide
/// everything.
const SATIATED_SECONDS: i64 = 1800;
/// A favourite is an explicit statement, worth a full satiated session.
const FAVOURITE_WEIGHT: f64 = 1.0;
/// No single station may own more than this share of the profile, however
/// often it is played. Someone who leaves one station on all day still gets
/// recommendations, not a mirror.
const STATION_CEILING: f64 = 4.0;

/// The listener as a weighted point in the genre graph.
#[derive(Debug, Clone, Default)]
pub struct Taste {
    /// genre_id -> weight, normalised so the strongest genre is 1.0.
    pub vector: HashMap<i64, f64>,
    /// Strongest genres by name, for explaining a recommendation.
    pub top: Vec<(String, f64)>,
    /// The country most of the listening came from, when there is one.
    pub home_country: Option<String>,
    pub stations_counted: usize,
    pub listens_counted: usize,
}

impl Taste {
    /// A profile with nothing in it cannot recommend, and callers must say so
    /// rather than quietly returning popular stations as if they were personal.
    pub fn is_empty(&self) -> bool {
        self.vector.is_empty()
    }
}

/// How much a single sitting says about preference: nothing below the skip
/// threshold, rising steeply through the first minutes, flat after half an hour.
fn dwell_weight(seconds: i64) -> f64 {
    if seconds < SKIP_SECONDS {
        return 0.0;
    }
    let capped = seconds.min(SATIATED_SECONDS) as f64;
    let span = (SATIATED_SECONDS as f64) / (SKIP_SECONDS as f64);
    (capped / SKIP_SECONDS as f64).ln() / span.ln()
}

/// Record a completed listening session. Short visits are stored rather than
/// dropped: the skip is itself data, and the weighting decides what it means.
pub fn record_listen(conn: &Connection, station_id: i64, seconds: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO listens (station_id, started_utc, seconds) VALUES (?1, ?2, ?3)",
        rusqlite::params![station_id, now_utc(), seconds.max(0)],
    )?;
    Ok(())
}

/// Build the taste profile from everything the listener has done.
pub fn profile(conn: &Connection) -> Result<Taste> {
    // Weight per station, from both sources of evidence.
    let mut station_weight: HashMap<i64, f64> = HashMap::new();
    let mut listens_counted = 0usize;

    let mut stmt = conn.prepare("SELECT station_id, seconds FROM listens")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
    for row in rows {
        let (station_id, seconds) = row?;
        listens_counted += 1;
        let w = dwell_weight(seconds);
        if w > 0.0 {
            let slot = station_weight.entry(station_id).or_insert(0.0);
            *slot = (*slot + w).min(STATION_CEILING);
        }
    }

    let mut stmt = conn.prepare("SELECT station_id FROM favourites")?;
    let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
    for row in rows {
        let slot = station_weight.entry(row?).or_insert(0.0);
        *slot = (*slot + FAVOURITE_WEIGHT).min(STATION_CEILING);
    }

    if station_weight.is_empty() {
        // Nothing cleared the skip threshold, but the visits still happened
        // and the caller may want to say so ("you've sampled 30 stations and
        // stayed on none").
        return Ok(Taste {
            listens_counted,
            ..Taste::default()
        });
    }

    // Spread each station's weight across the genres it claims, damped by how
    // many it claims — the tag-spam defence from artist matching. A station
    // listing thirty genres is not thirty times the evidence.
    let mut vector: HashMap<i64, f64> = HashMap::new();
    let mut country_weight: HashMap<String, f64> = HashMap::new();
    let mut umbrella: HashMap<i64, bool> = HashMap::new();

    for (&station_id, &weight) in &station_weight {
        let genres: Vec<i64> = conn
            .prepare_cached("SELECT genre_id FROM station_genres WHERE station_id = ?1")?
            .query_map([station_id], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        if let Some(cc) = conn
            .prepare_cached("SELECT country_code FROM stations WHERE id = ?1")?
            .query_row([station_id], |r| r.get::<_, Option<String>>(0))?
        {
            *country_weight.entry(cc).or_insert(0.0) += weight;
        }
        if genres.is_empty() {
            continue;
        }
        let share = weight / (genres.len() as f64).sqrt();

        // One station is one piece of evidence, so its own genres and their
        // ancestors combine by `max` within the station before being added to
        // the profile. Summing them instead let broad ancestors accumulate
        // once per child: a listener of doom, sludge and stoner metal came
        // out as a *rock* listener, with every genre they actually play
        // ranked below the umbrella none of their stations claim.
        let mut local: HashMap<i64, f64> = HashMap::new();
        for genre_id in genres {
            if is_umbrella(conn, genre_id, &mut umbrella)? {
                continue;
            }
            let slot = local.entry(genre_id).or_insert(0.0);
            *slot = slot.max(share);
            for (ancestor, depth) in ancestors_with_depth(conn, genre_id)? {
                let decayed = share * ANCESTOR_DECAY.powi(depth as i32);
                if decayed > 0.01 && !is_umbrella(conn, ancestor, &mut umbrella)? {
                    let slot = local.entry(ancestor).or_insert(0.0);
                    *slot = slot.max(decayed);
                }
            }
        }
        for (genre_id, weight) in local {
            *vector.entry(genre_id).or_insert(0.0) += weight;
        }
    }

    // Rarity weighting, the same idea bm25 already applies to text in
    // `search.rs`. Without it "rock" tied for the top of a doom-and-stoner
    // listener's profile: it is genuinely the common thread, and genuinely
    // useless for telling one station from another. A genre a fifth of the
    // catalogue claims cannot carry as much as one claimed by 0.3% of it.
    let catalogue: f64 = conn.query_row(
        "SELECT COUNT(*) FROM stations WHERE canonical_id IS NULL",
        [],
        |r| r.get::<_, i64>(0),
    )? as f64;
    if catalogue > 0.0 {
        for (&genre_id, weight) in vector.iter_mut() {
            let claimed: f64 = conn
                .prepare_cached(
                    "SELECT COUNT(*) FROM station_genres sg \
                     JOIN stations s ON s.id = sg.station_id \
                     WHERE sg.genre_id = ?1 AND s.canonical_id IS NULL",
                )?
                .query_row([genre_id], |r| r.get::<_, i64>(0))? as f64;
            *weight *= (1.0 + catalogue / claimed.max(1.0)).ln();
        }
    }

    let peak = vector.values().copied().fold(0.0_f64, f64::max);
    if peak > 0.0 {
        for w in vector.values_mut() {
            *w /= peak;
        }
    }

    let mut top: Vec<(String, f64)> = Vec::new();
    for (&genre_id, &weight) in &vector {
        let name: String = conn
            .prepare_cached("SELECT name FROM genres WHERE id = ?1")?
            .query_row([genre_id], |r| r.get(0))?;
        top.push((name, weight));
    }
    top.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    top.truncate(12);

    let home_country = country_weight
        .into_iter()
        .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
        .map(|(cc, _)| cc);

    Ok(Taste {
        vector,
        top,
        home_country,
        stations_counted: station_weight.len(),
        listens_counted,
    })
}

fn is_umbrella(conn: &Connection, genre_id: i64, cache: &mut HashMap<i64, bool>) -> Result<bool> {
    if let Some(&known) = cache.get(&genre_id) {
        return Ok(known);
    }
    let name: String = conn
        .prepare_cached("SELECT name FROM genres WHERE id = ?1")?
        .query_row([genre_id], |r| r.get(0))?;
    let verdict = is_umbrella_genre(&name);
    cache.insert(genre_id, verdict);
    Ok(verdict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_memory;
    use crate::ingest::{upsert_stations, RbStation};
    use crate::taxonomy::{embedded_seed, load_seed, map_station_tags};

    fn fixture(rows: &[RbStation]) -> Connection {
        let mut conn = open_memory().unwrap();
        load_seed(&mut conn, &embedded_seed()).unwrap();
        upsert_stations(&mut conn, rows).unwrap();
        map_station_tags(&mut conn).unwrap();
        conn
    }

    fn station(uuid: &str, name: &str, tags: &str, country: &str) -> RbStation {
        RbStation {
            stationuuid: uuid.into(),
            name: name.into(),
            url: format!("http://{uuid}/s"),
            tags: tags.into(),
            countrycode: country.into(),
            bitrate: 128,
            votes: 10,
            lastcheckok: 1,
            ..Default::default()
        }
    }

    fn id_of(conn: &Connection, uuid: &str) -> i64 {
        conn.query_row("SELECT id FROM stations WHERE uuid = ?1", [uuid], |r| {
            r.get(0)
        })
        .unwrap()
    }

    #[test]
    fn a_listener_with_no_history_has_no_taste() {
        let conn = fixture(&[station("a", "Some Station", "black metal", "SE")]);
        let taste = profile(&conn).unwrap();
        assert!(taste.is_empty(), "nothing played means nothing to infer");
        assert_eq!(taste.stations_counted, 0);
    }

    #[test]
    fn tuning_away_is_not_a_preference() {
        let conn = fixture(&[station("a", "Briefly Sampled", "black metal", "SE")]);
        let id = id_of(&conn, "a");
        // Three visits, none of which anyone would call listening.
        for _ in 0..3 {
            record_listen(&conn, id, 9).unwrap();
        }
        let taste = profile(&conn).unwrap();
        assert!(taste.is_empty(), "skips must not build a profile");
        assert_eq!(taste.listens_counted, 3, "but they are still recorded");
    }

    #[test]
    fn dwell_time_builds_the_profile_and_names_it() {
        let conn = fixture(&[station("a", "Long Player", "black metal", "SE")]);
        record_listen(&conn, id_of(&conn, "a"), 2400).unwrap();
        let taste = profile(&conn).unwrap();
        assert!(!taste.is_empty());
        assert_eq!(taste.stations_counted, 1);
        let names: Vec<&str> = taste.top.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"black metal"), "got {names:?}");
        // The parent genre arrives too, weaker — that is what makes adjacent
        // recommendation possible at all.
        assert!(names.contains(&"metal"), "got {names:?}");
        let black = taste.top.iter().find(|(n, _)| n == "black metal").unwrap().1;
        let metal = taste.top.iter().find(|(n, _)| n == "metal").unwrap().1;
        assert!(black > metal, "the specific genre must outweigh its parent");
    }

    #[test]
    fn a_broad_ancestor_cannot_outrank_the_genres_actually_played() {
        // Three sibling genres under the same umbrella. Summing each one's
        // ancestor contribution separately made "rock" the strongest thing in
        // the profile, above every genre the listener had actually chosen.
        let conn = fixture(&[station(
            "a",
            "Heavy Rotation",
            "doom metal, sludge metal, stoner rock",
            "US",
        )]);
        record_listen(&conn, id_of(&conn, "a"), 2400).unwrap();
        let taste = profile(&conn).unwrap();

        let weight = |name: &str| {
            taste
                .top
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, w)| *w)
                .unwrap_or(0.0)
        };
        let played = weight("doom metal").max(weight("sludge metal"));
        assert!(played > 0.0, "the played genres must be in the profile");
        for umbrella in ["rock", "metal"] {
            assert!(
                weight(umbrella) < played,
                "{umbrella} ({:.2}) must not outrank a genre actually played ({played:.2}): {:?}",
                weight(umbrella),
                taste.top
            );
        }
    }

    #[test]
    fn a_genre_half_the_catalogue_claims_says_less_than_a_rare_one() {
        let mut rows = vec![station("me", "What I Play", "rock, sludge metal", "US")];
        // A catalogue where "rock" is everywhere and sludge metal is not.
        for i in 0..40 {
            rows.push(station(
                &format!("bulk{i}"),
                &format!("Rock Station {i}"),
                "rock",
                "US",
            ));
        }
        let conn = fixture(&rows);
        record_listen(&conn, id_of(&conn, "me"), 2400).unwrap();
        let taste = profile(&conn).unwrap();

        let weight = |name: &str| {
            taste
                .top
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, w)| *w)
                .unwrap_or(0.0)
        };
        assert!(
            weight("sludge metal") > weight("rock"),
            "the rare genre discriminates, the common one does not: {:?}",
            taste.top
        );
    }

    #[test]
    fn one_station_left_running_cannot_own_the_profile() {
        let conn = fixture(&[
            station("loud", "Always On", "black metal", "SE"),
            station("quiet", "Occasional", "detroit techno", "US"),
        ]);
        for _ in 0..40 {
            record_listen(&conn, id_of(&conn, "loud"), SATIATED_SECONDS).unwrap();
        }
        record_listen(&conn, id_of(&conn, "quiet"), SATIATED_SECONDS).unwrap();
        let taste = profile(&conn).unwrap();
        let names: Vec<&str> = taste.top.iter().map(|(n, _)| n.as_str()).collect();
        assert!(
            names.contains(&"detroit techno"),
            "the ceiling must leave room for the rest of a listener: {names:?}"
        );
    }

    #[test]
    fn a_favourite_counts_without_ever_being_played() {
        let conn = fixture(&[station("a", "Starred", "detroit techno", "US")]);
        let id = id_of(&conn, "a");
        conn.execute(
            "INSERT INTO favourites (station_id, added_utc) VALUES (?1, '2026-08-05T00:00:00Z')",
            [id],
        )
        .unwrap();
        let taste = profile(&conn).unwrap();
        let names: Vec<&str> = taste.top.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"detroit techno"), "got {names:?}");
        assert_eq!(taste.home_country.as_deref(), Some("US"));
    }
}
