//! Collapsing duplicate station records.
//!
//! The directory carries the same stream many times over: **10,574 rows, 17%
//! of the library, share a stream URL with another row**, and one URL appears
//! 234 times. Left alone they fill result lists with the same station again
//! and again, which is the fastest way to make a ranked list look broken.
//!
//! Only exact stream-URL matches are collapsed. That is unambiguous — the same
//! URL is the same audio. Stations that merely share a name (`Radio Swiss
//! Jazz` at 128k MP3 and at 96k AAC) are left alone, because those are
//! genuinely different streams and picking one for the user would be a
//! judgement this layer has no business making.

use rusqlite::Connection;

use crate::Result;

#[derive(Debug, Default, Clone, Copy)]
pub struct DedupeStats {
    /// Distinct streams that had more than one record.
    pub groups: i64,
    /// Records folded into a canonical one.
    pub collapsed: i64,
    /// Tag links inherited by canonical records from their duplicates.
    pub tags_merged: i64,
}

/// Point every duplicate at a canonical record and inherit what it knew.
///
/// Idempotent: re-running after an ingest picks up only the new rows.
pub fn collapse_duplicates(conn: &mut Connection) -> Result<DedupeStats> {
    let tx = conn.transaction()?;

    // Best record for each stream: most voted, then best bitrate, then the
    // oldest id so the choice is stable across runs.
    tx.execute_batch(
        "DROP TABLE IF EXISTS temp.canon;
         CREATE TEMP TABLE canon AS
         SELECT stream_url, id AS canonical_id FROM (
           SELECT stream_url, id, ROW_NUMBER() OVER (
             PARTITION BY stream_url
             ORDER BY votes DESC, COALESCE(bitrate, 0) DESC, id ASC
           ) rn FROM stations
         ) WHERE rn = 1;
         CREATE INDEX temp.idx_canon_url ON canon(stream_url);",
    )?;

    // Restricted to rows whose pointer actually changes. Without the last
    // clause SQLite counts every row it rewrites, so a second run reports the
    // same records as freshly collapsed — a number that describes the query
    // rather than the work.
    let collapsed = tx.execute(
        "UPDATE stations SET canonical_id = (
             SELECT c.canonical_id FROM canon c WHERE c.stream_url = stations.stream_url)
         WHERE id <> (
             SELECT c.canonical_id FROM canon c WHERE c.stream_url = stations.stream_url)
           AND canonical_id IS NOT (
             SELECT c.canonical_id FROM canon c WHERE c.stream_url = stations.stream_url)",
        [],
    )? as i64;

    // A duplicate often carries tags the canonical record lacks — the same
    // stream listed twice by different submitters. Inheriting them is free
    // genre coverage.
    let tags_merged = tx.execute(
        "INSERT OR IGNORE INTO station_tags(station_id, tag_id) \
         SELECT s.canonical_id, st.tag_id FROM station_tags st \
         JOIN stations s ON s.id = st.station_id \
         WHERE s.canonical_id IS NOT NULL",
        [],
    )? as i64;

    tx.execute(
        // Carry both flags. Listing only the two key columns let `claimed`
        // take its DEFAULT 1, so a duplicate's *heard* genre arrived on the
        // canonical station as a claim it had never made — and no later
        // `pulse observed` run could undo it, since that only sets `observed`.
        "INSERT INTO station_genres(station_id, genre_id, claimed, observed) \
         SELECT s.canonical_id, sg.genre_id, MAX(sg.claimed), MAX(sg.observed) \
         FROM station_genres sg \
         JOIN stations s ON s.id = sg.station_id \
         WHERE s.canonical_id IS NOT NULL \
         GROUP BY s.canonical_id, sg.genre_id \
         ON CONFLICT(station_id, genre_id) DO UPDATE SET \
           claimed  = MAX(claimed,  excluded.claimed), \
           observed = MAX(observed, excluded.observed)",
        [],
    )?;

    // The search index stores a station's tags, so any canonical that
    // inherited some is now stale in it.
    tx.execute(
        "DELETE FROM station_fts WHERE rowid IN (SELECT DISTINCT canonical_id FROM stations \
         WHERE canonical_id IS NOT NULL)",
        [],
    )?;
    tx.execute(
        "INSERT INTO station_fts(rowid, name, tags, country, languages) \
         SELECT s.id, s.name, \
                COALESCE((SELECT GROUP_CONCAT(t.name, ' ') FROM station_tags st \
                          JOIN tags t ON t.id = st.tag_id WHERE st.station_id = s.id), ''), \
                COALESCE(s.country, ''), COALESCE(s.languages, '') \
         FROM stations s \
         WHERE s.id IN (SELECT DISTINCT canonical_id FROM stations WHERE canonical_id IS NOT NULL)",
        [],
    )?;

    // Duplicates themselves must leave the index, or they keep matching.
    tx.execute(
        "DELETE FROM station_fts WHERE rowid IN (SELECT id FROM stations WHERE canonical_id IS NOT NULL)",
        [],
    )?;

    let groups: i64 = tx.query_row(
        "SELECT COUNT(DISTINCT canonical_id) FROM stations WHERE canonical_id IS NOT NULL",
        [],
        |r| r.get(0),
    )?;

    tx.execute_batch("DROP TABLE IF EXISTS temp.canon;")?;
    tx.commit()?;

    Ok(DedupeStats {
        groups,
        collapsed,
        tags_merged,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_memory;
    use crate::ingest::{upsert_stations, RbStation};
    use crate::search::search;

    fn station(uuid: &str, name: &str, url: &str, tags: &str, votes: i64, bitrate: i64) -> RbStation {
        RbStation {
            stationuuid: uuid.into(),
            name: name.into(),
            url: url.into(),
            tags: tags.into(),
            votes,
            bitrate,
            lastcheckok: 1,
            ..Default::default()
        }
    }

    #[test]
    fn the_best_record_wins_and_the_rest_point_at_it() {
        let mut conn = open_memory().unwrap();
        upsert_stations(
            &mut conn,
            &[
                station("a", "Jazz FM (dupe)", "http://x/stream", "jazz", 10, 128),
                station("b", "Jazz FM", "http://x/stream", "smooth jazz", 900, 320),
                station("c", "Jazz FM (old)", "http://x/stream", "", 5, 64),
                station("d", "Other", "http://y/stream", "rock", 3, 128),
            ],
        )
        .unwrap();

        let stats = collapse_duplicates(&mut conn).unwrap();
        assert_eq!(stats.collapsed, 2, "two of three folded");
        assert_eq!(stats.groups, 1);

        let canonical: String = conn
            .query_row(
                "SELECT name FROM stations WHERE canonical_id IS NULL AND stream_url = 'http://x/stream'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(canonical, "Jazz FM", "most voted, best bitrate");

        // The untouched station keeps its independence.
        let solo: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM stations WHERE stream_url = 'http://y/stream' \
                 AND canonical_id IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(solo, 1);
    }

    #[test]
    fn the_canonical_inherits_tags_its_duplicates_had() {
        let mut conn = open_memory().unwrap();
        upsert_stations(
            &mut conn,
            &[
                station("a", "Best", "http://x/s", "", 900, 320),
                station("b", "Dupe", "http://x/s", "jazz,bebop", 1, 64),
            ],
        )
        .unwrap();
        collapse_duplicates(&mut conn).unwrap();

        let tags: Vec<String> = conn
            .prepare(
                "SELECT t.name FROM station_tags st JOIN tags t ON t.id = st.tag_id \
                 JOIN stations s ON s.id = st.station_id \
                 WHERE s.canonical_id IS NULL ORDER BY t.name",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(tags, ["bebop", "jazz"], "a record with no tags gained them");
    }

    #[test]
    fn duplicates_stop_appearing_in_search() {
        let mut conn = open_memory().unwrap();
        upsert_stations(
            &mut conn,
            &[
                station("a", "Jazz Tower", "http://x/s", "jazz", 900, 320),
                station("b", "Jazz Tower", "http://x/s", "jazz", 10, 128),
                station("c", "Jazz Tower", "http://x/s", "jazz", 5, 64),
            ],
        )
        .unwrap();
        assert_eq!(search(&conn, "jazz tower", 10).unwrap().len(), 3);

        collapse_duplicates(&mut conn).unwrap();
        let hits = search(&conn, "jazz tower", 10).unwrap();
        assert_eq!(hits.len(), 1, "one row for one stream");
        assert_eq!(hits[0].votes, 900, "and it is the best of them");
    }

    #[test]
    fn running_it_twice_changes_nothing() {
        let mut conn = open_memory().unwrap();
        upsert_stations(
            &mut conn,
            &[
                station("a", "One", "http://x/s", "jazz", 900, 320),
                station("b", "Two", "http://x/s", "rock", 10, 128),
            ],
        )
        .unwrap();
        let first = collapse_duplicates(&mut conn).unwrap();
        let second = collapse_duplicates(&mut conn).unwrap();
        assert_eq!(first.groups, second.groups);
        assert_eq!(second.collapsed, 0, "nothing left to fold");
        assert_eq!(search(&conn, "jazz", 10).unwrap().len(), 1);
    }
}
