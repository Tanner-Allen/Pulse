//! What is actually known about one song.
//!
//! Every field here is something a source *said*, not something Pulse worked
//! out: MusicBrainz supplies the recording's own title, credited artist,
//! length and the releases that carry it; Pulse's own play log supplies how
//! many stations have been heard playing it and when. Nothing is generated,
//! summarised or inferred — the Music DNA rejection is a rule about where
//! facts come from, and a prose blurb about a song would break it just as
//! surely as a waveform guess would.
//!
//! The one genuinely ambiguous field is "when did this come out". A song
//! appears on many releases, so there is no single answer; this records the
//! earliest release the matched recording appears on and labels it as that
//! rather than as the release date.

use rusqlite::{params, Connection, OptionalExtension};

use crate::artist::lookup_key;
use crate::musicbrainz::RecordingMatch;
use crate::{now_utc, Result};

/// Everything known about one song, and where each part came from.
#[derive(Debug, Clone)]
pub struct SongFacts {
    /// As MusicBrainz credits it, which is not always as the file tags it.
    pub artist: String,
    pub title: String,
    /// The recording's own length. `None` when MusicBrainz does not hold one.
    pub length_secs: Option<f64>,
    /// The earliest release carrying this recording — an album or single
    /// title, not "the" album, because a recording sits on many.
    pub earliest_release: Option<String>,
    /// That release's date, as MusicBrainz has it: `2008`, `2008-03`, or a
    /// full day. Kept verbatim rather than parsed, since the precision IS
    /// information — "1982" and "1982-05-03" are different claims.
    pub earliest_date: Option<String>,
    /// Album, Single, EP… from the release group.
    pub release_type: Option<String>,
    /// How many releases MusicBrainz has this recording on.
    pub release_count: i64,
    /// The MusicBrainz recording id, so any claim here is traceable.
    pub mbid: Option<String>,
    /// Distinct stations Pulse has heard play it — its own evidence, not a
    /// provider's.
    pub heard_on_stations: i64,
    /// First and last time Pulse heard it, UTC.
    pub first_heard: Option<String>,
    pub last_heard: Option<String>,
}

/// The cached facts for a song, without asking anyone.
///
/// The interface calls this on a click, so it must never reach the network:
/// MusicBrainz allows one request a second and a UI that stalls on a lookup
/// is a UI that stalls.
pub fn cached_facts(conn: &Connection, artist: &str, title: &str) -> Result<Option<SongFacts>> {
    let row = conn
        .prepare_cached(
            "SELECT artist, title, length_secs, earliest_release, earliest_date, \
                    release_type, release_count, mbid \
             FROM songs WHERE artist_key = ?1 AND title_key = ?2",
        )?
        .query_row(params![lookup_key(artist), lookup_key(title)], |r| {
            Ok(SongFacts {
                artist: r.get(0)?,
                title: r.get(1)?,
                length_secs: r.get(2)?,
                earliest_release: r.get(3)?,
                earliest_date: r.get(4)?,
                release_type: r.get(5)?,
                release_count: r.get(6)?,
                mbid: r.get(7)?,
                heard_on_stations: 0,
                first_heard: None,
                last_heard: None,
            })
        })
        .optional()?;
    let Some(mut facts) = row else {
        return Ok(None);
    };
    attach_heard(conn, &mut facts, artist, title)?;
    Ok(Some(facts))
}

/// What Pulse itself has heard, which needs no provider at all.
fn attach_heard(
    conn: &Connection,
    facts: &mut SongFacts,
    artist: &str,
    title: &str,
) -> Result<()> {
    let row = conn
        .prepare_cached(
            "SELECT COUNT(DISTINCT station_id), MIN(observed_utc), MAX(observed_utc) \
             FROM plays \
             WHERE UFOLD(artist_name) = ?1 AND UFOLD(track_name) = ?2",
        )?
        .query_row(params![lookup_key(artist), lookup_key(title)], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })
        .optional()?;
    if let Some((stations, first, last)) = row {
        facts.heard_on_stations = stations;
        facts.first_heard = first;
        facts.last_heard = last;
    }
    Ok(())
}

/// Ask MusicBrainz about a song and remember the answer.
///
/// Slow by design and never on a click path. A miss is stored too — as a row
/// with a null mbid — so a song MusicBrainz does not hold is asked about once
/// rather than on every view.
pub fn resolve_song(
    conn: &Connection,
    client: &reqwest::blocking::Client,
    artist: &str,
    title: &str,
) -> Result<Option<SongFacts>> {
    if let Some(hit) = cached_facts(conn, artist, title)? {
        return Ok(Some(hit));
    }
    let found = crate::musicbrainz::search_recording(client, artist, title)?;
    store(conn, artist, title, found.as_ref())?;
    cached_facts(conn, artist, title)
}

fn store(
    conn: &Connection,
    artist: &str,
    title: &str,
    found: Option<&RecordingMatch>,
) -> Result<()> {
    conn.execute(
        "INSERT INTO songs(artist_key, title_key, artist, title, length_secs, \
                           earliest_release, earliest_date, release_type, \
                           release_count, mbid, fetched_utc) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) \
         ON CONFLICT(artist_key, title_key) DO UPDATE SET \
           artist = excluded.artist, title = excluded.title, \
           length_secs = excluded.length_secs, \
           earliest_release = excluded.earliest_release, \
           earliest_date = excluded.earliest_date, \
           release_type = excluded.release_type, \
           release_count = excluded.release_count, \
           mbid = excluded.mbid, fetched_utc = excluded.fetched_utc",
        params![
            lookup_key(artist),
            lookup_key(title),
            // The credited name when there is one, the asked-for name when
            // there is not — a miss still records what was asked.
            found.map(|f| f.artist.clone()).unwrap_or_else(|| artist.to_string()),
            found.map(|f| f.title.clone()).unwrap_or_else(|| title.to_string()),
            found.and_then(|f| f.length_secs),
            found.and_then(|f| f.earliest_release.clone()),
            found.and_then(|f| f.earliest_date.clone()),
            found.and_then(|f| f.release_type.clone()),
            found.map_or(0i64, |f| f.release_count),
            found.map(|f| f.mbid.clone()),
            now_utc(),
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_memory;

    fn seed(conn: &Connection) {
        conn.execute_batch(
            "INSERT INTO stations(id, uuid, name, stream_url, first_seen_utc, updated_utc)
               VALUES (1,'u1','A','http://a',' ',' '),(2,'u2','B','http://b',' ',' ');
             INSERT INTO plays(station_id, raw_title, artist_name, track_name, observed_utc) VALUES
               (1,'Sister Nancy - Bam Bam','Sister Nancy','Bam Bam','2026-08-01T00:00:00Z'),
               (2,'SISTER NANCY - BAM BAM','SISTER NANCY','BAM BAM','2026-08-20T00:00:00Z'),
               (1,'other','Someone','Else','2026-08-02T00:00:00Z');",
        )
        .unwrap();
    }

    /// A song Pulse has heard carries its own evidence even before any
    /// provider is asked — and the two spellings on air are one song, which
    /// is the whole reason both sides fold through lookup_key.
    #[test]
    fn heard_evidence_folds_the_two_spellings_into_one_song() {
        let conn = open_memory().unwrap();
        seed(&conn);
        store(&conn, "Sister Nancy", "Bam Bam", None).unwrap();

        let facts = cached_facts(&conn, "sister  nancy", "bam bam!")
            .unwrap()
            .expect("a stored song is found however the caller spells it");
        assert_eq!(facts.heard_on_stations, 2, "two stations, one song");
        assert_eq!(facts.first_heard.as_deref(), Some("2026-08-01T00:00:00Z"));
        assert_eq!(facts.last_heard.as_deref(), Some("2026-08-20T00:00:00Z"));
        // A miss is still a stored answer, so it is asked about once.
        assert!(facts.mbid.is_none());
    }

    /// A song nobody has asked about yet is absent, not empty — the
    /// interface has to be able to tell "not looked up" from "looked up and
    /// MusicBrainz had nothing".
    #[test]
    fn an_unasked_song_is_absent() {
        let conn = open_memory().unwrap();
        seed(&conn);
        assert!(cached_facts(&conn, "Sister Nancy", "Bam Bam").unwrap().is_none());
    }
}
