//! Artists as genre vectors, and the stations that match them.
//!
//! This is the honest version of "music like TOOL" for a radio app. Pulse
//! cannot compare songs it has never heard, but MusicBrainz publishes weighted
//! community tags per artist — Tool comes back as progressive metal 40,
//! alternative metal 19, progressive rock 19 — and those tags are genres the
//! taxonomy already holds. So the comparison happens in a space Pulse owns:
//! an artist becomes a weighted point in the genre graph, a station becomes
//! the set of genres it claims, and similarity is their overlap.

use std::collections::HashMap;

use rusqlite::{params, Connection, OptionalExtension};

use crate::taxonomy::{ancestors_with_depth, normalize_genre};
use crate::{now_utc, Error, Result};

/// How much of a tag's weight carries to its parent genre per step up the
/// graph. A station tagged *metal* is real but weaker evidence for an artist
/// tagged *progressive metal*.
const ANCESTOR_DECAY: f64 = 0.45;
/// Below MusicBrainz's own confidence, a name match is a guess.
pub const MIN_MATCH_SCORE: u8 = 90;

#[derive(Debug, Clone)]
pub struct Artist {
    pub id: i64,
    pub mbid: Option<String>,
    pub name: String,
    pub country: Option<String>,
    pub match_score: u8,
}

/// A station that plays this artist's kind of music, and why.
#[derive(Debug, Clone)]
pub struct StationMatch {
    pub station_id: i64,
    pub name: String,
    pub country_code: Option<String>,
    pub bitrate: Option<i64>,
    pub votes: i64,
    /// 0..1, the share of the artist's genre weight this station covers.
    pub affinity: f64,
    /// The genres responsible, strongest first — the explanation.
    pub shared_genres: Vec<String>,
}

pub(crate) fn lookup_key(name: &str) -> String {
    name.trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The primary artist of a *featuring* credit, when the string is one.
///
/// Deliberately narrow. `feat.` / `ft.` / `featuring` is the one separator no
/// group is named after, so splitting on it cannot invent an artist. `&` and
/// `,` are NOT split, and that is a measured decision rather than caution:
/// Hall & Oates, Earth Wind & Fire and Simon & Garfunkel are all single
/// artists carrying those characters, and MusicBrainz already answers the
/// whole string for them. Splitting "Hall & Oates" would file its plays under
/// somebody called "Hall" -- an invented answer, which is the one thing this
/// project's identification rule forbids.
fn primary_artist(name: &str) -> Option<String> {
    const SEPARATORS: [&str; 3] = ["featuring", "feat", "ft"];
    let lower = name.to_lowercase();
    let mut cut = None;
    for sep in SEPARATORS {
        let mut from = 0;
        while let Some(hit) = lower[from..].find(sep) {
            let at = from + hit;
            let end = at + sep.len();
            // Whole word only: "Featurecast" and "Daft Punk" are not credits.
            let before_ok = at == 0
                || !lower[..at]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric());
            let after_ok = lower[end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric());
            if before_ok && after_ok && at > 0 {
                cut = Some(cut.map_or(at, |c: usize| c.min(at)));
                break;
            }
            from = end;
        }
    }
    let head = name[..cut?].trim_end_matches([' ', '(', '[', '-', ',']).trim();
    (!head.is_empty() && head.len() < name.len()).then(|| head.to_string())
}

pub fn find_cached(conn: &Connection, name: &str) -> Result<Option<Artist>> {
    Ok(conn
        .prepare_cached(
            "SELECT id, mbid, name, country, match_score FROM artists WHERE lookup_key = ?1",
        )?
        .query_row([lookup_key(name)], |r| {
            Ok(Artist {
                id: r.get(0)?,
                mbid: r.get(1)?,
                name: r.get(2)?,
                country: r.get(3)?,
                match_score: r.get::<_, i64>(4)? as u8,
            })
        })
        .optional()?)
}

/// Resolve an artist against MusicBrainz and store its genre vector.
///
/// Refuses names that are themselves genres. MusicBrainz matched the string
/// "Deep House" to an obscure artist at score 100 — provider confidence has to
/// be reconciled against what we already know, and we know the vocabulary.
pub fn resolve_and_store(
    conn: &mut Connection,
    client: &reqwest::blocking::Client,
    name: &str,
) -> Result<Option<Artist>> {
    if let Some(hit) = find_cached(conn, name)? {
        return Ok(Some(hit));
    }
    if let Some(key) = normalize_genre(name) {
        let is_genre: bool = conn
            .prepare_cached("SELECT 1 FROM genres WHERE name = ?1")?
            .query_row([&key], |_| Ok(true))
            .optional()?
            .unwrap_or(false);
        if is_genre {
            return Err(Error::NotAnArtist(name.to_string()));
        }
    }

    let mut found = crate::musicbrainz::search_artist(client, name)?
        .filter(|f| f.score >= MIN_MATCH_SCORE);

    // A collaboration string is not an artist. "Swedish House Mafia feat.
    // John Martin" is nobody in MusicBrainz, so the play went unidentified
    // and the whole credit was lost -- measured at 3,771 such names in the
    // real log. Falling back to the primary artist recovers the play and
    // still names somebody who genuinely made the record.
    //
    // ONLY after the whole name has failed, so a group whose name really
    // contains the separator is protected by its own success.
    if found.is_none() {
        if let Some(primary) = primary_artist(name) {
            // A second request is a second request; keep the pace MusicBrainz
            // asks for rather than borrowing against the caller's gap.
            std::thread::sleep(crate::musicbrainz::RATE_LIMIT);
            found = crate::musicbrainz::search_artist(client, &primary)?
                .filter(|f| f.score >= MIN_MATCH_SCORE);
        }
    }

    let Some(found) = found else {
        return Ok(None);
    };

    // Tag name -> genre id, weighted by vote count and normalised so the
    // artist's strongest tag is 1.0, then spread up the graph.
    let top_count = found.tags.first().map_or(1, |(_, c)| *c).max(1) as f64;
    let mut vector: HashMap<i64, f64> = HashMap::new();
    for (tag, count) in &found.tags {
        let Some(key) = normalize_genre(tag) else {
            continue;
        };
        // An umbrella tag describes a shelf, not a sound, and would drag the
        // vector toward every broad station in the database.
        if crate::taxonomy::is_umbrella_genre(&key) {
            continue;
        }
        let genre_id: Option<i64> = conn
            .prepare_cached("SELECT id FROM genres WHERE name = ?1")?
            .query_row([&key], |r| r.get(0))
            .optional()?;
        let Some(genre_id) = genre_id else { continue };
        let weight = *count as f64 / top_count;
        let slot = vector.entry(genre_id).or_insert(0.0);
        *slot = slot.max(weight);
        for (ancestor, depth) in ancestors_with_depth(conn, genre_id)? {
            let decayed = weight * ANCESTOR_DECAY.powi(depth as i32);
            if decayed > 0.01 && !is_umbrella_id(conn, ancestor)? {
                let slot = vector.entry(ancestor).or_insert(0.0);
                *slot = slot.max(decayed);
            }
        }
    }
    if vector.is_empty() {
        return Ok(None);
    }

    let tx = conn.transaction()?;
    let artist_id = upsert_artist(&tx, &found, name)?;
    tx.execute("DELETE FROM artist_genres WHERE artist_id = ?1", [artist_id])?;
    for (genre_id, weight) in &vector {
        tx.execute(
            "INSERT INTO artist_genres (artist_id, genre_id, weight) VALUES (?1, ?2, ?3)",
            params![artist_id, genre_id, weight],
        )?;
    }
    tx.commit()?;

    Ok(Some(Artist {
        id: artist_id,
        mbid: Some(found.mbid),
        name: found.name,
        country: found.country,
        match_score: found.score,
    }))
}

/// Insert or refresh the row for one resolved artist, returning its id.
///
/// Split out so the case that shipped broken can be tested without a network
/// round trip. `artists` is unique on lookup_key AND on mbid, and the second
/// one is reached constantly: "Beatles" and "The Beatles" are different
/// lookup keys that MusicBrainz answers with the same artist. Handling only
/// the lookup_key conflict made every such name fail with a UNIQUE violation,
/// which `resolve_pending` counted as "could not be asked" and therefore never
/// recorded as a miss — so it was re-asked, and failed again, on every run
/// since the feature shipped.
///
/// The same MusicBrainz artist under a second name is not a new artist. The
/// variant gets no row of its own; its plays point at the existing one, which
/// takes them out of the pending set for good.
fn upsert_artist(
    tx: &rusqlite::Transaction<'_>,
    found: &crate::musicbrainz::ArtistMatch,
    name: &str,
) -> Result<i64> {
    tx.execute(
        "INSERT INTO artists (mbid, name, lookup_key, country, match_score, resolved_utc) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT(lookup_key) DO UPDATE SET mbid = excluded.mbid, name = excluded.name, \
             country = excluded.country, match_score = excluded.match_score, \
             resolved_utc = excluded.resolved_utc \
         ON CONFLICT(mbid) DO NOTHING",
        params![
            found.mbid,
            found.name,
            lookup_key(name),
            found.country,
            found.score as i64,
            now_utc()
        ],
    )?;
    let by_key: Option<i64> = tx
        .query_row(
            "SELECT id FROM artists WHERE lookup_key = ?1",
            [lookup_key(name)],
            |r| r.get(0),
        )
        .optional()?;
    match by_key {
        Some(id) => Ok(id),
        // The name was a variant: the row already existed under its own key,
        // and the mbid is what identifies it.
        None => Ok(tx.query_row(
            "SELECT id FROM artists WHERE mbid = ?1",
            [&found.mbid],
            |r| r.get(0),
        )?),
    }
}

fn is_umbrella_id(conn: &Connection, genre_id: i64) -> Result<bool> {
    let name: Option<String> = conn
        .prepare_cached("SELECT name FROM genres WHERE id = ?1")?
        .query_row([genre_id], |r| r.get(0))
        .optional()?;
    Ok(name.is_some_and(|n| crate::taxonomy::is_umbrella_genre(&n)))
}

pub fn genre_vector(conn: &Connection, artist_id: i64) -> Result<Vec<(String, f64)>> {
    let mut out: Vec<(String, f64)> = conn
        .prepare(
            "SELECT g.name, ag.weight FROM artist_genres ag \
             JOIN genres g ON g.id = ag.genre_id WHERE ag.artist_id = ?1",
        )?
        .query_map([artist_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(out)
}

/// Stations whose claimed genres best cover the artist's vector.
///
/// Dividing by the square root of how many genres a station claims is the same
/// tag-spam defence search uses: a station listing thirty genres overlaps
/// everything and means nothing.
pub fn matching_stations(
    conn: &Connection,
    artist_id: i64,
    limit: usize,
) -> Result<Vec<StationMatch>> {
    let total_weight: f64 = conn.query_row(
        "SELECT COALESCE(SUM(weight), 0) FROM artist_genres WHERE artist_id = ?1",
        [artist_id],
        |r| r.get(0),
    )?;
    if total_weight <= 0.0 {
        return Ok(Vec::new());
    }

    let mut stmt = conn.prepare(
        "SELECT s.id, s.name, s.country_code, s.bitrate, s.votes, g.name, ag.weight, \
                (SELECT COUNT(*) FROM station_genres x \
                  WHERE x.station_id = s.id AND x.claimed = 1) AS claimed \
         FROM artist_genres ag \
         JOIN station_genres sg ON sg.genre_id = ag.genre_id \
         JOIN stations s ON s.id = sg.station_id \
         JOIN genres g ON g.id = ag.genre_id \
         WHERE ag.artist_id = ?1",
    )?;
    struct Acc {
        name: String,
        country_code: Option<String>,
        bitrate: Option<i64>,
        votes: i64,
        claimed: i64,
        weight: f64,
        genres: Vec<(String, f64)>,
    }
    let mut by_station: HashMap<i64, Acc> = HashMap::new();
    let rows = stmt.query_map([artist_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<i64>>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, f64>(6)?,
            r.get::<_, i64>(7)?,
        ))
    })?;
    for row in rows {
        let (id, name, cc, bitrate, votes, genre, weight, claimed) = row?;
        let acc = by_station.entry(id).or_insert_with(|| Acc {
            name,
            country_code: cc,
            bitrate,
            votes,
            claimed,
            weight: 0.0,
            genres: Vec::new(),
        });
        acc.weight += weight;
        acc.genres.push((genre, weight));
    }

    let mut out: Vec<StationMatch> = by_station
        .into_iter()
        .map(|(station_id, mut acc)| {
            acc.genres.sort_by(|a, b| b.1.total_cmp(&a.1));
            acc.genres.truncate(4);
            StationMatch {
                station_id,
                name: acc.name,
                country_code: acc.country_code,
                bitrate: acc.bitrate,
                votes: acc.votes,
                affinity: (acc.weight / total_weight) / (acc.claimed.max(1) as f64).sqrt(),
                shared_genres: acc.genres.into_iter().map(|(g, _)| g).collect(),
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.affinity
            .total_cmp(&a.affinity)
            .then_with(|| b.votes.cmp(&a.votes))
            .then_with(|| a.name.cmp(&b.name))
    });
    out.truncate(limit);
    Ok(out)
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
                genres: vec![
                    "metal".into(),
                    "progressive metal".into(),
                    "alternative metal".into(),
                    "jazz".into(),
                ],
                edges: vec![
                    ("progressive metal".into(), "metal".into()),
                    ("alternative metal".into(), "metal".into()),
                ],
                aliases: vec![],
            },
        )
        .unwrap();
        let station = |uuid: &str, name: &str, tags: &str| RbStation {
            stationuuid: uuid.into(),
            name: name.into(),
            url: "http://example.com/s".into(),
            tags: tags.into(),
            ..Default::default()
        };
        upsert_stations(
            &mut conn,
            &[
                station("u-prog", "Prog Only", "progressive metal"),
                station("u-metal", "General Metal", "metal"),
                station("u-jazz", "Jazz Only", "jazz"),
                station(
                    "u-spam",
                    "Everything Radio",
                    "progressive metal,alternative metal,metal,jazz",
                ),
            ],
        )
        .unwrap();
        map_station_tags(&mut conn).unwrap();
        conn
    }

    /// Stand in for a MusicBrainz response so the ranking is testable offline.
    fn store_vector(conn: &Connection, pairs: &[(&str, f64)]) -> i64 {
        conn.execute(
            "INSERT INTO artists (mbid, name, lookup_key, match_score, resolved_utc) \
             VALUES ('mbid', 'Test Artist', 'test artist', 100, '2026-08-04T00:00:00Z')",
            [],
        )
        .unwrap();
        let artist_id = conn.last_insert_rowid();
        for (genre, weight) in pairs {
            let gid: i64 = conn
                .query_row("SELECT id FROM genres WHERE name = ?1", [genre], |r| r.get(0))
                .unwrap();
            conn.execute(
                "INSERT INTO artist_genres (artist_id, genre_id, weight) VALUES (?1, ?2, ?3)",
                params![artist_id, gid, weight],
            )
            .unwrap();
        }
        artist_id
    }

    #[test]
    fn the_most_specific_station_wins() {
        let conn = setup();
        let artist = store_vector(&conn, &[("progressive metal", 1.0), ("metal", 0.45)]);
        let hits = matching_stations(&conn, artist, 10).unwrap();
        assert_eq!(hits[0].name, "Prog Only");
        assert!(hits.iter().all(|h| h.name != "Jazz Only"), "no shared genre");
    }

    #[test]
    fn a_tag_spammer_cannot_win_on_overlap_alone() {
        let conn = setup();
        // The spam station shares every genre, so raw overlap would rank it first.
        let artist = store_vector(
            &conn,
            &[
                ("progressive metal", 1.0),
                ("alternative metal", 0.5),
                ("metal", 0.45),
            ],
        );
        let hits = matching_stations(&conn, artist, 10).unwrap();
        assert_eq!(hits[0].name, "Prog Only", "got {:?}", hits[0].name);
        let spam = hits.iter().find(|h| h.name == "Everything Radio").unwrap();
        assert!(spam.affinity < hits[0].affinity);
    }

    #[test]
    fn matches_explain_themselves() {
        let conn = setup();
        let artist = store_vector(&conn, &[("progressive metal", 1.0), ("metal", 0.45)]);
        let hits = matching_stations(&conn, artist, 10).unwrap();
        assert_eq!(hits[0].shared_genres, ["progressive metal"]);
        let general = hits.iter().find(|h| h.name == "General Metal").unwrap();
        assert_eq!(general.shared_genres, ["metal"]);
    }

    /// The credit separator is split; the ones that appear inside real band
    /// names are not. Measured against the live log before this was written:
    /// 3,771 unidentified names carry a featuring credit, while `&` and `,`
    /// belong to artists like Hall & Oates that MusicBrainz answers whole.
    #[test]
    fn only_featuring_credits_are_split() {
        assert_eq!(
            primary_artist("Swedish House Mafia feat. John Martin").as_deref(),
            Some("Swedish House Mafia")
        );
        assert_eq!(
            primary_artist("Clean Bandit ft. Zara Larsson").as_deref(),
            Some("Clean Bandit")
        );
        assert_eq!(
            primary_artist("Calvin Harris Featuring Rihanna").as_deref(),
            Some("Calvin Harris")
        );
        // Bracketed credits are the same credit with punctuation.
        assert_eq!(
            primary_artist("Eminem (feat. Dido)").as_deref(),
            Some("Eminem")
        );
        // These are single artists. Splitting them would invent someone.
        assert_eq!(primary_artist("Hall & Oates"), None);
        assert_eq!(primary_artist("Earth, Wind & Fire"), None);
        assert_eq!(primary_artist("Martin Garrix & Ed Sheeran"), None);
        // Substrings are not separators.
        assert_eq!(primary_artist("Featurecast"), None);
        assert_eq!(primary_artist("Daft Punk"), None);
        // Nothing in front of the credit means nothing to fall back to.
        assert_eq!(primary_artist("feat. Somebody"), None);
    }

    #[test]
    fn lookup_keys_fold_punctuation_and_case() {
        assert_eq!(lookup_key("  Sigur Rós "), "sigur rós");
        assert_eq!(lookup_key("AC/DC"), "acdc");
        assert_eq!(lookup_key("Godspeed You! Black Emperor"), "godspeed you black emperor");
    }
}

/// An artist ranked by how much their sound overlaps another's.
#[derive(Debug, Clone)]
pub struct SimilarArtist {
    pub artist_id: i64,
    pub name: String,
    /// Cosine similarity of the two genre vectors, 0..1.
    pub similarity: f64,
}

/// Artists whose genre vectors point the same way as this one's.
///
/// Cosine over `artist_genres`, computed in SQL against every artist sharing
/// at least one genre — disjoint vectors have similarity zero and are never
/// candidates, so the join is the filter. The corpus is every artist the
/// resolver has ever identified, which grows with every sweep.
pub fn similar_artists(
    conn: &Connection,
    artist_id: i64,
    limit: usize,
) -> Result<Vec<SimilarArtist>> {
    let self_norm: f64 = conn.query_row(
        "SELECT COALESCE(SUM(weight*weight), 0) FROM artist_genres WHERE artist_id = ?1",
        [artist_id],
        |r| r.get(0),
    )?;
    if self_norm <= 0.0 {
        return Ok(Vec::new());
    }
    // The pool is cut by dot²/norm2, which orders identically to the cosine
    // the caller sees (self_norm is constant across candidates; dots are
    // non-negative). The earlier cut on raw dot sliced through tie groups
    // arbitrarily -- identically-tagged artists share identical vectors, so
    // ties are structural, and on the real library thirteen 88%-similar
    // artists were dropped for MF DOOM while 80% ones were shown, with the
    // survivors changing on any reindex. The id tie-break makes equal
    // cosines stable instead of a scan-order lottery.
    let mut stmt = conn.prepare(
        "WITH pool AS ( \
           SELECT a.id AS id, a.name AS name, \
                  SUM(mine.weight * theirs.weight) AS dot, \
                  (SELECT SUM(weight*weight) FROM artist_genres \
                    WHERE artist_id = a.id) AS norm2 \
           FROM artist_genres mine \
           JOIN artist_genres theirs ON theirs.genre_id = mine.genre_id \
                AND theirs.artist_id != mine.artist_id \
           JOIN artists a ON a.id = theirs.artist_id \
           WHERE mine.artist_id = ?1 \
           GROUP BY a.id \
         ) \
         SELECT id, name, dot, norm2 FROM pool \
         ORDER BY (dot * dot) / MAX(norm2, 1e-12) DESC, id LIMIT ?2",
    )?;
    let pool = (limit * 4).max(40);
    let mut out: Vec<SimilarArtist> = stmt
        .query_map(rusqlite::params![artist_id, pool as i64], |r| {
            let dot: f64 = r.get(2)?;
            let norm2: f64 = r.get(3)?;
            Ok(SimilarArtist {
                artist_id: r.get(0)?,
                name: r.get(1)?,
                similarity: dot / (self_norm.sqrt() * norm2.sqrt().max(f64::EPSILON)),
            })
        })?
        .collect::<std::result::Result<_, _>>()?;
    out.sort_by(|a, b| b.similarity.total_cmp(&a.similarity));
    out.truncate(limit);
    Ok(out)
}

/// A song actually heard on air by one of the given artists — never invented,
/// always traceable to a station that played it.
#[derive(Debug, Clone)]
pub struct HeardSong {
    pub artist: String,
    pub track: String,
    /// Distinct stations this exact song was heard on.
    pub stations: i64,
}

/// Real songs by the given artists, ranked by how widely they were heard.
pub fn songs_by_artists(
    conn: &Connection,
    artist_ids: &[i64],
    limit: usize,
) -> Result<Vec<HeardSong>> {
    if artist_ids.is_empty() {
        return Ok(Vec::new());
    }
    // rusqlite has no array binding; the ids are integers from our own
    // database, so formatting them into the IN list is safe.
    let ids = artist_ids
        .iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT a.name, p.track_name, COUNT(DISTINCT p.station_id) AS heard_on \
         FROM plays p \
         JOIN artists a ON a.id = p.artist_id \
         WHERE p.artist_id IN ({ids}) AND p.track_name IS NOT NULL \
               AND LENGTH(TRIM(p.track_name)) > 0 \
         GROUP BY p.artist_id, LOWER(TRIM(p.track_name)) \
         ORDER BY heard_on DESC, a.name \
         LIMIT ?1"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map([limit as i64], |r| {
            Ok(HeardSong {
                artist: r.get(0)?,
                track: r.get(1)?,
                stations: r.get(2)?,
            })
        })?
        .collect::<std::result::Result<_, _>>()?;
    Ok(rows)
}

#[cfg(test)]
mod similarity_tests {
    use super::*;
    use crate::db::open_memory;

    /// Vectors chosen so the right answer is arithmetic, not opinion:
    /// twin has an identical vector (cosine 1.0), cousin shares one genre of
    /// two, stranger shares nothing and must not appear at all.
    fn fixture() -> (Connection, i64) {
        let conn = open_memory().unwrap();
        conn.execute_batch(
            "INSERT INTO genres(id, name) VALUES (1,'doom metal'),(2,'stoner rock'),(3,'salsa');
             INSERT INTO artists(id, mbid, name, lookup_key, match_score, resolved_utc) VALUES
               (10,'m1','Target','target',100,'2026-08-15'),
               (11,'m2','Twin','twin',100,'2026-08-15'),
               (12,'m3','Cousin','cousin',100,'2026-08-15'),
               (13,'m4','Stranger','stranger',100,'2026-08-15');
             INSERT INTO artist_genres(artist_id, genre_id, weight) VALUES
               (10,1,1.0),(10,2,0.5),
               (11,1,1.0),(11,2,0.5),
               (12,1,0.4),
               (13,3,1.0);",
        )
        .unwrap();
        (conn, 10)
    }

    #[test]
    fn cosine_ranks_identical_above_partial_and_omits_disjoint() {
        let (conn, target) = fixture();
        let similar = similar_artists(&conn, target, 10).unwrap();
        let names: Vec<&str> = similar.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Twin", "Cousin"], "{similar:?}");
        assert!((similar[0].similarity - 1.0).abs() < 1e-9, "identical vector is 1.0");
        assert!(similar[1].similarity < 0.95 && similar[1].similarity > 0.5);
    }

    #[test]
    fn songs_come_only_from_what_was_actually_heard() {
        let (conn, _) = fixture();
        conn.execute_batch(
            "INSERT INTO stations(id, uuid, name, stream_url, first_seen_utc, updated_utc)
               VALUES (1,'u1','S1','http://x','2026','2026'),(2,'u2','S2','http://y','2026','2026');
             INSERT INTO plays(station_id, raw_title, artist_id, track_name, observed_utc) VALUES
               (1,'Twin - Widely Heard',11,'Widely Heard','2026-08-15'),
               (2,'Twin - Widely Heard',11,'Widely Heard','2026-08-15'),
               (1,'Twin - Once',11,'Once','2026-08-15'),
               (1,'Cousin - Their Song',12,'Their Song','2026-08-15'),
               (1,'Cousin - Untitled',12,NULL,'2026-08-15');",
        )
        .unwrap();
        let songs = songs_by_artists(&conn, &[11, 12], 10).unwrap();
        assert_eq!(songs[0].track, "Widely Heard");
        assert_eq!(songs[0].stations, 2, "two distinct stations");
        assert_eq!(songs.len(), 3, "the NULL-track play is not a song: {songs:?}");
    }

    #[test]
    fn an_artist_with_no_vector_has_no_neighbours() {
        let (conn, _) = fixture();
        conn.execute(
            "INSERT INTO artists(id, mbid, name, lookup_key, match_score, resolved_utc)
             VALUES (99,'m99','Empty','empty',100,'2026-08-15')",
            [],
        )
        .unwrap();
        assert!(similar_artists(&conn, 99, 10).unwrap().is_empty());
    }

    /// Two names, one MusicBrainz artist — the case that shipped broken.
    ///
    /// `artists` is unique on mbid as well as on lookup_key, and until
    /// 2026-08-17 the upsert only handled the second of those. "Beatles"
    /// arriving after "The Beatles" raised UNIQUE, which `resolve_pending`
    /// counted as an unreachable network failure and so never recorded — it
    /// was re-asked and failed identically on every run from then on.
    #[test]
    fn a_second_name_for_one_artist_reuses_its_row() {
        let (mut conn, _) = fixture();
        let found = crate::musicbrainz::ArtistMatch {
            mbid: "b10bbbfc-cf9e-42e0-be17-e2c3e1d2600d".into(),
            name: "The Beatles".into(),
            score: 100,
            country: Some("GB".into()),
            disambiguation: None,
            tags: vec![],
        };

        let tx = conn.transaction().unwrap();
        let first = upsert_artist(&tx, &found, "The Beatles").unwrap();
        // The same artist, reached by a name that keys differently.
        let second = upsert_artist(&tx, &found, "Beatles").unwrap();
        tx.commit().unwrap();

        assert_eq!(first, second, "one artist, so one row");
        let rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM artists WHERE mbid = ?1",
                [&found.mbid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1, "the variant must not create a second row");
        // The original name keeps its key: the row does not chase whichever
        // variant was seen last, which would un-cache the first name.
        let key: String = conn
            .query_row("SELECT lookup_key FROM artists WHERE id = ?1", [first], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(key, lookup_key("The Beatles"));
    }
}
