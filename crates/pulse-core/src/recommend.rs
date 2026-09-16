//! Recommendation: the taste vector, matched against the catalogue, with the
//! three sliders the spec asks for acting as weights on signals that already
//! exist rather than as three separate features.
//!
//! The spec lists ten sliders and eighteen sort modes. Measured against the
//! data, they are re-weightings of a handful of signals — genre affinity,
//! popularity, and origin — and *underground↔popular* is a sign flip on one
//! term, not a mode. Three sliders cover what the data can actually support;
//! more would be dials wired to nothing.
//!
//! Every result explains itself, because a recommendation you cannot argue
//! with is a recommendation you cannot trust.

use std::collections::{HashMap, HashSet};

use rusqlite::Connection;

use crate::search::UNHEALTHY_AFTER;
use crate::taste::Taste;
use crate::Result;

/// Genre affinity is the anchor; the sliders tilt, they do not steer.
const W_TASTE: f64 = 1.0;
const W_POPULARITY: f64 = 0.25;
const W_ORIGIN: f64 = 0.15;
/// Popularity is log-damped and normalised against roughly the busiest
/// station in the directory, so the term stays inside 0..1.
const POPULARITY_CEILING: f64 = 430_000.0;

/// Each slider runs -1..+1 and names its poles. Zero is neutral.
#[derive(Debug, Clone, Copy)]
pub struct Sliders {
    /// -1 underground · +1 popular
    pub popularity: f64,
    /// -1 familiar · +1 experimental
    pub adventure: f64,
    /// -1 local · +1 worldwide
    pub reach: f64,
}

impl Default for Sliders {
    fn default() -> Self {
        Self {
            popularity: 0.0,
            adventure: 0.0,
            reach: 0.0,
        }
    }
}

impl Sliders {
    fn clamped(self) -> Self {
        Self {
            popularity: self.popularity.clamp(-1.0, 1.0),
            adventure: self.adventure.clamp(-1.0, 1.0),
            reach: self.reach.clamp(-1.0, 1.0),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Recommendation {
    pub station_id: i64,
    pub name: String,
    pub country_code: Option<String>,
    pub bitrate: Option<i64>,
    pub votes: i64,
    pub score: f64,
    /// Genres it shares with the profile, strongest first — the "because".
    pub because: Vec<String>,
    /// Genres it brings that the profile does not have yet. Empty is a
    /// perfectly good answer; it means this is squarely in your lane.
    pub new_to_you: Vec<String>,
}

/// Stations worth trying next, given what the listener already plays.
///
/// Returns empty when the profile is empty. Filling that gap with popular
/// stations would be dishonest — the shelf says "for you" and would mean
/// "for anyone".
pub fn recommend(
    conn: &Connection,
    taste: &Taste,
    sliders: Sliders,
    limit: usize,
) -> Result<Vec<Recommendation>> {
    if taste.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let sliders = sliders.clamped();
    // 0 = only what you already play · 1 = must bring something new.
    let adventure = (sliders.adventure + 1.0) / 2.0;

    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS taste_vec (genre_id INTEGER PRIMARY KEY, weight REAL); \
         DELETE FROM taste_vec;",
    )?;
    {
        let mut insert =
            conn.prepare("INSERT INTO taste_vec (genre_id, weight) VALUES (?1, ?2)")?;
        for (&genre_id, &weight) in &taste.vector {
            insert.execute(rusqlite::params![genre_id, weight])?;
        }
    }

    struct Acc {
        name: String,
        country_code: Option<String>,
        bitrate: Option<i64>,
        votes: i64,
        clicks: i64,
        claimed: i64,
        /// Every genre link the station carries, claimed AND observed --
        /// the denominator `matched` actually counts against.
        links: i64,
        shared: f64,
        matched: i64,
        genres: Vec<(String, f64)>,
    }

    // Anything already favourited or genuinely listened to is not a
    // discovery. Excluding it is what separates this from a "more of what
    // you have" shelf.
    let mut stmt = conn.prepare(
        "SELECT s.id, s.name, s.country_code, s.bitrate, s.votes, s.click_count, \
                g.name, tv.weight, \
                (SELECT COUNT(*) FROM station_genres x \
                  WHERE x.station_id = s.id AND x.claimed = 1) AS claimed, \
                (SELECT COUNT(*) FROM station_genres x \
                  WHERE x.station_id = s.id) AS links \
         FROM taste_vec tv \
         JOIN station_genres sg ON sg.genre_id = tv.genre_id \
         JOIN stations s ON s.id = sg.station_id \
         JOIN genres g ON g.id = tv.genre_id \
         WHERE s.canonical_id IS NULL \
           AND s.health_fails < ?1 \
           AND s.id NOT IN (SELECT station_id FROM favourites) \
           AND s.id NOT IN (SELECT station_id FROM listens WHERE seconds >= 30)",
    )?;

    let mut by_station: HashMap<i64, Acc> = HashMap::new();
    let rows = stmt.query_map([UNHEALTHY_AFTER], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<i64>>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, f64>(7)?,
            r.get::<_, i64>(8)?,
            r.get::<_, i64>(9)?,
        ))
    })?;
    for row in rows {
        let (id, name, cc, bitrate, votes, clicks, genre, weight, claimed, links) = row?;
        let acc = by_station.entry(id).or_insert_with(|| Acc {
            name,
            country_code: cc,
            bitrate,
            votes,
            clicks,
            claimed,
            links,
            shared: 0.0,
            matched: 0,
            genres: Vec::new(),
        });
        acc.shared += weight;
        acc.matched += 1;
        acc.genres.push((genre, weight));
    }

    let mut scored: Vec<Recommendation> = by_station
        .into_iter()
        .map(|(station_id, mut acc)| {
            let claimed = acc.claimed.max(1);
            // Same tag-spam damping as artist matching: claiming thirty
            // genres must not be thirty times the evidence.
            let affinity = acc.shared / (claimed as f64).sqrt();
            // What share of this station is outside the profile already.
            // Against ALL of its genre links: `matched` counts joined rows
            // from both universes (claimed and observed), so the denominator
            // must too. Dividing by claimed-only sent novelty NEGATIVE on
            // observed-heavy stations, and the adventure slider then punished
            // precisely the stations Pulse had profiled itself -- the same
            // "a row is not a claim" bug class the 08-12 sweep fixed in every
            // other reader of this table.
            let novelty = 1.0 - (acc.matched as f64 / acc.links.max(1) as f64);
            // Experimental still requires a connection — a station with no
            // affinity is not adventurous, it is unrelated.
            let taste_term = affinity * ((1.0 - adventure) + adventure * novelty);

            let reach = (1.0 + (acc.votes + acc.clicks).max(0) as f64).ln()
                / (1.0 + POPULARITY_CEILING).ln();
            let popularity_term = sliders.popularity * reach;

            let at_home = match (&acc.country_code, &taste.home_country) {
                (Some(cc), Some(home)) => cc == home,
                _ => false,
            };
            // Local pulls the listener's own country up; worldwide pushes it
            // down. One term, two directions.
            let origin_term = if at_home { -sliders.reach } else { 0.0 };

            acc.genres.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            acc.genres.truncate(3);

            Recommendation {
                station_id,
                name: acc.name,
                country_code: acc.country_code,
                bitrate: acc.bitrate,
                votes: acc.votes,
                score: taste_term * W_TASTE
                    + popularity_term * W_POPULARITY
                    + origin_term * W_ORIGIN,
                because: acc.genres.into_iter().map(|(g, _)| g).collect(),
                new_to_you: Vec::new(),
            }
        })
        .collect();

    scored.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.votes.cmp(&a.votes))
            .then_with(|| a.name.cmp(&b.name))
    });
    // One station per shelf slot. The bitrate variants are separate rows on
    // purpose, but a shelf of six that spends four slots on SomaFM Metal
    // Detector is a shelf of three. The list is already in preference order,
    // so the first variant seen is the best one.
    let mut seen: HashSet<String> = HashSet::new();
    scored.retain(|rec| seen.insert(crate::normalize::variant_key(&rec.name)));
    scored.truncate(limit);

    // Only the survivors need the second half of their explanation.
    let known: HashSet<i64> = taste.vector.keys().copied().collect();
    for rec in &mut scored {
        let fresh: Vec<String> = conn
            .prepare_cached(
                "SELECT g.id, g.name FROM station_genres sg \
                 JOIN genres g ON g.id = sg.genre_id WHERE sg.station_id = ?1",
            )?
            .query_map([rec.station_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|(id, _)| !known.contains(id))
            .map(|(_, name)| name)
            .collect();
        rec.new_to_you = fresh.into_iter().take(2).collect();
        rec.new_to_you.sort();
    }

    Ok(scored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_memory;
    use crate::ingest::{upsert_stations, RbStation};
    use crate::taste::{profile, record_listen};
    use crate::taxonomy::{embedded_seed, load_seed, map_station_tags};

    fn station(uuid: &str, name: &str, tags: &str, country: &str, votes: i64) -> RbStation {
        RbStation {
            stationuuid: uuid.into(),
            name: name.into(),
            url: format!("http://{uuid}/s"),
            tags: tags.into(),
            countrycode: country.into(),
            bitrate: 128,
            votes,
            lastcheckok: 1,
            ..Default::default()
        }
    }

    fn fixture(rows: &[RbStation]) -> Connection {
        let mut conn = open_memory().unwrap();
        load_seed(&mut conn, &embedded_seed()).unwrap();
        upsert_stations(&mut conn, rows).unwrap();
        map_station_tags(&mut conn).unwrap();
        conn
    }

    fn id_of(conn: &Connection, uuid: &str) -> i64 {
        conn.query_row("SELECT id FROM stations WHERE uuid = ?1", [uuid], |r| {
            r.get(0)
        })
        .unwrap()
    }

    fn names(recs: &[Recommendation]) -> Vec<&str> {
        recs.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn an_empty_profile_recommends_nothing_rather_than_guessing() {
        let conn = fixture(&[station("a", "Anything", "black metal", "SE", 50)]);
        let taste = profile(&conn).unwrap();
        let recs = recommend(&conn, &taste, Sliders::default(), 10).unwrap();
        assert!(recs.is_empty(), "'for you' must not mean 'for anyone'");
    }

    #[test]
    fn recommendations_follow_the_profile_and_say_why() {
        let conn = fixture(&[
            station("seed", "What I Play", "black metal", "SE", 40),
            station("near", "Also Black Metal", "black metal", "NO", 40),
            station("far", "Unrelated Polka", "polka", "AT", 40),
        ]);
        record_listen(&conn, id_of(&conn, "seed"), 3000).unwrap();
        let taste = profile(&conn).unwrap();
        let recs = recommend(&conn, &taste, Sliders::default(), 10).unwrap();

        assert_eq!(names(&recs), ["Also Black Metal"], "polka shares nothing");
        assert!(
            recs[0].because.contains(&"black metal".to_string()),
            "every recommendation must explain itself: {:?}",
            recs[0].because
        );
    }

    #[test]
    fn what_you_already_play_is_not_a_discovery() {
        let conn = fixture(&[
            station("seed", "What I Play", "black metal", "SE", 40),
            station("new", "Somewhere New", "black metal", "NO", 40),
        ]);
        record_listen(&conn, id_of(&conn, "seed"), 3000).unwrap();
        let taste = profile(&conn).unwrap();
        let recs = recommend(&conn, &taste, Sliders::default(), 10).unwrap();
        assert!(
            !names(&recs).contains(&"What I Play"),
            "the station that built the profile cannot be the recommendation"
        );
    }

    #[test]
    fn the_popularity_slider_flips_the_order_it_does_not_change_the_pool() {
        let conn = fixture(&[
            station("seed", "What I Play", "black metal", "SE", 40),
            station("big", "Well Known", "black metal", "NO", 90_000),
            station("small", "Barely Known", "black metal", "FI", 2),
        ]);
        record_listen(&conn, id_of(&conn, "seed"), 3000).unwrap();
        let taste = profile(&conn).unwrap();

        let popular = recommend(
            &conn,
            &taste,
            Sliders {
                popularity: 1.0,
                ..Default::default()
            },
            10,
        )
        .unwrap();
        let underground = recommend(
            &conn,
            &taste,
            Sliders {
                popularity: -1.0,
                ..Default::default()
            },
            10,
        )
        .unwrap();

        assert_eq!(names(&popular)[0], "Well Known");
        assert_eq!(names(&underground)[0], "Barely Known");
        assert_eq!(
            popular.len(),
            underground.len(),
            "a slider re-ranks; it must not silently shrink the catalogue"
        );
    }

    #[test]
    fn experimental_prefers_a_station_that_brings_something_new() {
        let conn = fixture(&[
            station("seed", "What I Play", "black metal", "SE", 40),
            station("pure", "Same Again", "black metal", "NO", 40),
            station("wide", "Black Metal And Beyond", "black metal, detroit techno", "FI", 40),
        ]);
        record_listen(&conn, id_of(&conn, "seed"), 3000).unwrap();
        let taste = profile(&conn).unwrap();

        let familiar = recommend(
            &conn,
            &taste,
            Sliders {
                adventure: -1.0,
                ..Default::default()
            },
            10,
        )
        .unwrap();
        let experimental = recommend(
            &conn,
            &taste,
            Sliders {
                adventure: 1.0,
                ..Default::default()
            },
            10,
        )
        .unwrap();

        assert_eq!(names(&familiar)[0], "Same Again");
        assert_eq!(names(&experimental)[0], "Black Metal And Beyond");
        assert_eq!(
            experimental[0].new_to_you,
            vec!["detroit techno"],
            "the novelty must be named, not just scored"
        );
    }

    #[test]
    fn local_and_worldwide_pull_in_opposite_directions() {
        let conn = fixture(&[
            station("seed", "What I Play", "black metal", "SE", 40),
            station("home", "Swedish Station", "black metal", "SE", 40),
            station("away", "Norwegian Station", "black metal", "NO", 40),
        ]);
        record_listen(&conn, id_of(&conn, "seed"), 3000).unwrap();
        let taste = profile(&conn).unwrap();
        assert_eq!(taste.home_country.as_deref(), Some("SE"));

        let local = recommend(
            &conn,
            &taste,
            Sliders {
                reach: -1.0,
                ..Default::default()
            },
            10,
        )
        .unwrap();
        let worldwide = recommend(
            &conn,
            &taste,
            Sliders {
                reach: 1.0,
                ..Default::default()
            },
            10,
        )
        .unwrap();

        assert_eq!(names(&local)[0], "Swedish Station");
        assert_eq!(names(&worldwide)[0], "Norwegian Station");
    }
}
