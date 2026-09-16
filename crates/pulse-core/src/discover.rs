//! Discovery seeded by the listener's own files.
//!
//! The local library says who the listener already keeps; MusicBrainz's
//! community vectors say what those artists sound like; the observed-play
//! corpus says which real songs by *other* such artists actually exist on
//! air. Identification plus knowledge, never waveform guessing — the Music
//! DNA rejection holds here exactly as it does everywhere else.

use rusqlite::Connection;

use crate::Result;

/// An artist suggested because the library points at their sound, plus the
/// evidence: the strongest genres they share with the library's profile.
#[derive(Debug, Clone)]
pub struct DiscoveredArtist {
    pub artist_id: i64,
    pub name: String,
    /// Dot product against the library profile, normalised by the
    /// candidate's own magnitude — comparable across candidates.
    pub score: f64,
    pub because: Vec<String>,
}

/// How many of the library's own artists were recognisable — the honest
/// denominator every suggestion rests on.
#[derive(Debug, Clone, Default)]
pub struct DiscoverBasis {
    pub local_artists: usize,
    pub recognised: usize,
}

/// The library's own artists resolved to ids, each carrying a vote weight.
///
/// The weight is what makes this the listener's taste rather than a set: an
/// artist held thirty-one times steers more than a one-track single, because
/// keeping thirty-one tracks of someone IS the taste signal. Log-damped —
/// `ln(1 + held)` — so a 400-track playlist of one artist leans on the
/// profile without owning it: 31 tracks votes ~3.5x a single, not 31x.
///
/// Still capped by track count so the query stays bounded on a huge library;
/// `recognised` is counted separately so the cap can never make it lie.
fn local_artist_ids(conn: &Connection, cap: usize) -> Result<(Vec<(i64, f64)>, DiscoverBasis)> {
    let mut stmt = conn.prepare_cached(
        "SELECT a.id, COUNT(*) AS held \
         FROM (SELECT UFOLD(artist) AS k FROM local_tracks \
               WHERE artist IS NOT NULL AND LENGTH(TRIM(artist)) > 0) lt \
         JOIN artists a ON a.lookup_key = lt.k \
         GROUP BY a.id ORDER BY held DESC LIMIT ?1",
    )?;
    let ids: Vec<(i64, f64)> = stmt
        .query_map([cap as i64], |r| {
            let id: i64 = r.get(0)?;
            let held: i64 = r.get(1)?;
            Ok((id, (1.0 + held as f64).ln()))
        })?
        .collect::<std::result::Result<_, _>>()?;
    let local_artists: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT ULOWER(TRIM(artist))) FROM local_tracks \
         WHERE artist IS NOT NULL AND LENGTH(TRIM(artist)) > 0",
        [],
        |r| r.get(0),
    )?;
    let recognised: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT a.id) \
         FROM (SELECT DISTINCT UFOLD(artist) AS k FROM local_tracks \
               WHERE artist IS NOT NULL AND LENGTH(TRIM(artist)) > 0) lt \
         JOIN artists a ON a.lookup_key = lt.k",
        [],
        |r| r.get(0),
    )?;
    let basis = DiscoverBasis {
        local_artists: local_artists as usize,
        recognised: recognised as usize,
    };
    Ok((ids, basis))
}

/// Artists the library does NOT hold whose sound points where the library
/// points. The join over shared genres is the filter: a disjoint artist
/// simply never becomes a candidate.
pub fn discover_artists(
    conn: &Connection,
    limit: usize,
) -> Result<(Vec<DiscoveredArtist>, DiscoverBasis)> {
    let (local, basis) = local_artist_ids(conn, 200)?;
    if local.is_empty() {
        return Ok((Vec::new(), basis));
    }
    // Ids and weights come from our own query above; formatting them into the
    // statement is the same pattern songs_by_artists already uses. The VALUES
    // table carries each local artist's vote weight into the join, so the dot
    // product is over the library's PROPORTIONS rather than its set — an
    // artist held thirty-one times steers harder than a stray single.
    let ids = local
        .iter()
        .map(|(id, _)| id.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let votes = local
        .iter()
        .map(|(id, w)| format!("({id},{w:.6})"))
        .collect::<Vec<_>>()
        .join(",");
    // The pool is cut by the SAME metric the final ranking uses -- dot²/norm2
    // is monotonic with the normalised score (dots here are non-negative), and
    // needs no sqrt. Cutting on raw dot while ranking on the normalised score
    // made the printed top-N an artifact of pool size: on the real library the
    // true best candidates (A$AP Rocky at 94.9, Big Daddy Kane at 94.1) never
    // entered the pool at any practical limit, and asking for more results
    // changed who was "best". The id tie-break keeps equal scores stable
    // across reindexes rather than scan-order lottery.
    let sql = format!(
        "WITH vote(artist_id, w) AS (VALUES {votes}), \
         pool AS ( \
           SELECT a.id AS id, a.name AS name, \
                  SUM(mine.weight * vote.w * theirs.weight) AS dot, \
                  (SELECT SUM(weight*weight) FROM artist_genres \
                    WHERE artist_id = a.id) AS norm2 \
           FROM artist_genres mine \
           JOIN vote ON vote.artist_id = mine.artist_id \
           JOIN artist_genres theirs ON theirs.genre_id = mine.genre_id \
           JOIN artists a ON a.id = theirs.artist_id \
           WHERE theirs.artist_id NOT IN ({ids}) \
           GROUP BY a.id \
         ) \
         SELECT id, name, dot, norm2 FROM pool \
         ORDER BY (dot * dot) / MAX(norm2, 1e-12) DESC, id LIMIT ?1"
    );
    let pool = (limit * 4).max(60);
    let mut stmt = conn.prepare(&sql)?;
    let mut out: Vec<DiscoveredArtist> = stmt
        .query_map([pool as i64], |r| {
            let dot: f64 = r.get(2)?;
            let norm2: f64 = r.get(3)?;
            Ok(DiscoveredArtist {
                artist_id: r.get(0)?,
                name: r.get(1)?,
                score: dot / norm2.sqrt().max(f64::EPSILON),
                because: Vec::new(),
            })
        })?
        .collect::<std::result::Result<_, _>>()?;
    // A second exclusion, by folded NAME rather than by id. The id filter
    // above only knows the artists the lookup_key join recognised — but a row
    // can carry the person under a different key than the library's tag does:
    // MusicBrainz spells Fu‐Schnickens with U+2010 where the file tag has an
    // ASCII hyphen, and the feat-fallback stores a primary artist under the
    // full credit string's key. Both leaked ALREADY-HELD artists into the
    // suggestions on the real library, which is discovery at its silliest.
    // Folding both sides the way lookup_key folds catches what the ids miss.
    let held: std::collections::HashSet<String> = conn
        .prepare_cached(
            "SELECT DISTINCT TRIM(artist) FROM local_tracks \
             WHERE artist IS NOT NULL AND LENGTH(TRIM(artist)) > 0",
        )?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .map(|n| crate::artist::lookup_key(&n))
        .collect();
    out.retain(|c| !held.contains(&crate::artist::lookup_key(&c.name)));
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out.truncate(limit);

    // The explanation each suggestion must carry: its strongest genres that
    // the library also holds.
    let mut because_stmt = conn.prepare(&format!(
        "SELECT g.name FROM artist_genres ag \
         JOIN genres g ON g.id = ag.genre_id \
         WHERE ag.artist_id = ?1 \
           AND ag.genre_id IN (SELECT DISTINCT genre_id FROM artist_genres \
                               WHERE artist_id IN ({ids})) \
         ORDER BY ag.weight DESC LIMIT 3"
    ))?;
    for artist in &mut out {
        artist.because = because_stmt
            .query_map([artist.artist_id], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
    }
    Ok((out, basis))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_memory;

    /// The library holds Target (doom/stoner). Kin shares those genres and
    /// must be suggested; Held is already in the library and must not be;
    /// Stranger shares nothing and must not appear at all.
    fn fixture() -> Connection {
        let conn = open_memory().unwrap();
        conn.execute_batch(
            "INSERT INTO genres(id, name) VALUES (1,'doom metal'),(2,'stoner rock'),(3,'salsa');
             INSERT INTO artists(id, mbid, name, lookup_key, match_score, resolved_utc) VALUES
               (10,'m1','Target','target',100,'2026-08-16'),
               (11,'m2','Kin','kin',100,'2026-08-16'),
               (12,'m3','Stranger','stranger',100,'2026-08-16');
             INSERT INTO artist_genres(artist_id, genre_id, weight) VALUES
               (10,1,1.0),(10,2,0.6),
               (11,1,0.9),(11,2,0.5),
               (12,3,1.0);
             INSERT INTO local_tracks(path, root, folder, artist, title, file_mtime, scanned_utc)
               VALUES ('/x/a.mp3','/x','','Target','Song A',0,'2026-08-16'),
                      ('/x/b.mp3','/x','','TARGET  ','Song B',0,'2026-08-16');",
        )
        .unwrap();
        conn
    }

    #[test]
    fn suggests_kin_never_the_held_or_the_disjoint() {
        let conn = fixture();
        let (found, basis) = discover_artists(&conn, 10).unwrap();
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["Kin"], "{found:?}");
        assert!(found[0].because.contains(&"doom metal".to_string()));
        // Two spellings of one artist resolve to one recognised id.
        assert_eq!((basis.local_artists, basis.recognised), (1, 1), "{basis:?}");
    }

    /// The library's proportions are the taste. Ten tracks of a doom artist
    /// and one stray salsa single must point discovery at doom kin, not give
    /// each equal say — before the vote weighting, both steered equally and
    /// a candidate sharing the single's genre could tie a candidate sharing
    /// the collection's.
    #[test]
    fn a_kept_artist_outvotes_a_stray_single() {
        let conn = open_memory().unwrap();
        conn.execute_batch(
            "INSERT INTO genres(id, name) VALUES (1,'doom metal'),(2,'salsa');
             INSERT INTO artists(id, mbid, name, lookup_key, match_score, resolved_utc) VALUES
               (10,'m1','Kept','kept',100,'2026-08-22'),
               (11,'m2','Stray','stray',100,'2026-08-22'),
               (20,'m3','Doom Kin','doom kin',100,'2026-08-22'),
               (21,'m4','Salsa Kin','salsa kin',100,'2026-08-22');
             INSERT INTO artist_genres(artist_id, genre_id, weight) VALUES
               (10,1,1.0),(11,2,1.0),(20,1,1.0),(21,2,1.0);",
        )
        .unwrap();
        // Ten tracks of Kept, one of Stray.
        for i in 0..10 {
            conn.execute(
                "INSERT INTO local_tracks(path, root, folder, artist, title, file_mtime, scanned_utc)
                 VALUES (?1,'/x','','Kept','t',0,'2026-08-22')",
                [format!("/x/kept{i}.mp3")],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO local_tracks(path, root, folder, artist, title, file_mtime, scanned_utc)
             VALUES ('/x/stray.mp3','/x','','Stray','t',0,'2026-08-22')",
            [],
        )
        .unwrap();

        let (found, _) = discover_artists(&conn, 10).unwrap();
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Doom Kin", "Salsa Kin"],
            "the kept artist's kin must rank first: {found:?}"
        );
        assert!(
            found[0].score > found[1].score * 2.0,
            "ten tracks must steer decisively harder than one: {} vs {}",
            found[0].score,
            found[1].score
        );
    }

    /// An artist the library already holds must never be suggested, even when
    /// their MusicBrainz row is keyed under a different string than the file
    /// tag — the U+2010 hyphen and the feat-fallback's full-credit key both
    /// produced exactly that on the real library.
    #[test]
    fn a_held_artist_is_never_suggested_whatever_key_their_row_carries() {
        let conn = open_memory().unwrap();
        conn.execute_batch(
            "INSERT INTO genres(id, name) VALUES (1,'boom bap');
             INSERT INTO artists(id, mbid, name, lookup_key, match_score, resolved_utc) VALUES
               (10,'m1','Held Anchor','held anchor',100,'2026-08-22'),
               -- The same person the library holds, but the row is named with
               -- a U+2010 hyphen and keyed under a feat-credit string.
               (20,'m2','Fu\u{2010}Schnickens','fu schnickens feat somebody',100,'2026-08-22'),
               (21,'m3','Genuinely New','genuinely new',100,'2026-08-22');
             INSERT INTO artist_genres(artist_id, genre_id, weight) VALUES
               (10,1,1.0),(20,1,0.9),(21,1,0.8);
             INSERT INTO local_tracks(path, root, folder, artist, title, file_mtime, scanned_utc) VALUES
               ('/x/a.mp3','/x','','Held Anchor','t',0,'2026-08-22'),
               ('/x/b.mp3','/x','','Fu-Schnickens','t',0,'2026-08-22');",
        )
        .unwrap();
        let (found, _) = discover_artists(&conn, 10).unwrap();
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Genuinely New"],
            "the held artist leaked back in: {found:?}"
        );
    }

    #[test]
    fn an_empty_library_discovers_nothing_rather_than_everything() {
        let conn = open_memory().unwrap();
        let (found, basis) = discover_artists(&conn, 10).unwrap();
        assert!(found.is_empty());
        assert_eq!(basis.recognised, 0);
    }
}
