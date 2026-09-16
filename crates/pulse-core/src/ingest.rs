//! Radio Browser ingest: paged bulk fetch plus idempotent upserts, with all
//! normalization applied before anything touches the database.

use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;

use crate::normalize::{
    clean_bitrate, clean_country_code, clean_languages, clean_name, clean_tags, non_empty,
    pick_stream_url,
};
use crate::{now_utc, Result};

pub const SERVERS: &[&str] = &[
    "https://de1.api.radio-browser.info",
    "https://de2.api.radio-browser.info",
];

/// A station exactly as Radio Browser serves it. Every field defaults so one
/// malformed record cannot abort a 10k-row page.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RbStation {
    #[serde(default)]
    pub stationuuid: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub url_resolved: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub favicon: String,
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub countrycode: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub tags: String,
    #[serde(default)]
    pub votes: i64,
    #[serde(default)]
    pub codec: String,
    #[serde(default)]
    pub bitrate: i64,
    #[serde(default)]
    pub hls: i64,
    #[serde(default)]
    pub lastcheckok: i64,
    #[serde(default)]
    pub lastchecktime_iso8601: Option<String>,
    #[serde(default)]
    pub lastchangetime_iso8601: Option<String>,
    #[serde(default)]
    pub clickcount: i64,
    #[serde(default)]
    pub clicktrend: i64,
    #[serde(default)]
    pub ssl_error: i64,
    #[serde(default)]
    pub geo_lat: Option<f64>,
    #[serde(default)]
    pub geo_long: Option<f64>,
}

/// MusicBrainz and Wikidata both require a User-Agent that identifies the
/// application and a way to contact its author; anonymous clients get blocked.
pub fn http_client() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent("Pulse/0.1 (personal music-discovery project; 94666951+Xer0z-gh@users.noreply.github.com)")
        .timeout(std::time::Duration::from_secs(300))
        .build()?)
}

pub fn fetch_page(
    client: &reqwest::blocking::Client,
    base: &str,
    limit: usize,
    offset: usize,
) -> Result<Vec<RbStation>> {
    let url = format!("{base}/json/stations/search?limit={limit}&offset={offset}&hidebroken=true");
    Ok(client.get(url).send()?.error_for_status()?.json()?)
}

/// A page of stations, most recently edited first.
///
/// `changetimestamp` is the directory's own ordering key — `lastchangetime`
/// is *not* a valid one and silently falls back to ordering by name, which
/// would make a delta sync read the alphabet instead of the changes.
pub fn fetch_changed_page(
    client: &reqwest::blocking::Client,
    base: &str,
    limit: usize,
    offset: usize,
) -> Result<Vec<RbStation>> {
    let url = format!(
        "{base}/json/stations/search?limit={limit}&offset={offset}\
         &hidebroken=true&order=changetimestamp&reverse=true"
    );
    Ok(client.get(url).send()?.error_for_status()?.json()?)
}

/// The newest change the library has already seen.
pub fn change_watermark(conn: &rusqlite::Connection) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT MAX(changed_utc) FROM stations", [], |r| r.get(0))?)
}

#[derive(Debug, Default, Clone, Copy)]
pub struct IngestStats {
    pub inserted: u64,
    pub updated: u64,
    pub skipped: u64,
}

const INSERT_SQL: &str = "INSERT INTO stations (uuid, name, stream_url, homepage, favicon, \
    country, country_code, state, languages, codec, bitrate, is_hls, ssl_error, votes, \
    click_count, click_trend, geo_lat, geo_lon, last_check_ok, last_check_utc, changed_utc, \
    first_seen_utc, updated_utc) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, \
    ?19, ?20, ?21, ?22, ?23)";

const UPDATE_SQL: &str = "UPDATE stations SET name = ?2, stream_url = ?3, homepage = ?4, \
    favicon = ?5, country = ?6, country_code = ?7, state = ?8, languages = ?9, codec = ?10, \
    bitrate = ?11, is_hls = ?12, ssl_error = ?13, votes = ?14, click_count = ?15, \
    click_trend = ?16, geo_lat = ?17, geo_lon = ?18, last_check_ok = ?19, last_check_utc = ?20, \
    changed_utc = ?21, updated_utc = ?22 WHERE id = ?1";

/// Upsert one page inside a single transaction. Idempotent: re-running the
/// same page updates in place, and `first_seen_utc` survives updates.
pub fn upsert_stations(conn: &mut Connection, stations: &[RbStation]) -> Result<IngestStats> {
    let mut stats = IngestStats::default();
    let now = now_utc();
    let tx = conn.transaction()?;
    for st in stations {
        let uuid = st.stationuuid.trim();
        if uuid.is_empty() {
            stats.skipped += 1;
            continue;
        }
        let (Some(name), Some(stream_url)) =
            (clean_name(&st.name), pick_stream_url(&st.url_resolved, &st.url))
        else {
            stats.skipped += 1;
            continue;
        };
        let tags = clean_tags(&st.tags);
        let country = non_empty(&st.country);
        let country_code = clean_country_code(&st.countrycode);
        let state = non_empty(&st.state);
        let languages = clean_languages(&st.language);
        let codec = non_empty(&st.codec);
        let bitrate = clean_bitrate(st.bitrate);
        let homepage = non_empty(&st.homepage);
        let favicon = non_empty(&st.favicon);

        let existing: Option<i64> = tx
            .prepare_cached("SELECT id FROM stations WHERE uuid = ?1")?
            .query_row([uuid], |r| r.get(0))
            .optional()?;
        let id = match existing {
            Some(id) => {
                tx.prepare_cached(UPDATE_SQL)?.execute(params![
                    id,
                    name,
                    stream_url,
                    homepage,
                    favicon,
                    country,
                    country_code,
                    state,
                    languages,
                    codec,
                    bitrate,
                    st.hls,
                    st.ssl_error,
                    st.votes,
                    st.clickcount,
                    st.clicktrend,
                    st.geo_lat,
                    st.geo_long,
                    st.lastcheckok,
                    st.lastchecktime_iso8601,
                    st.lastchangetime_iso8601,
                    now,
                ])?;
                stats.updated += 1;
                id
            }
            None => {
                tx.prepare_cached(INSERT_SQL)?.execute(params![
                    uuid,
                    name,
                    stream_url,
                    homepage,
                    favicon,
                    country,
                    country_code,
                    state,
                    languages,
                    codec,
                    bitrate,
                    st.hls,
                    st.ssl_error,
                    st.votes,
                    st.clickcount,
                    st.clicktrend,
                    st.geo_lat,
                    st.geo_long,
                    st.lastcheckok,
                    st.lastchecktime_iso8601,
                    st.lastchangetime_iso8601,
                    now,
                    now,
                ])?;
                stats.inserted += 1;
                tx.last_insert_rowid()
            }
        };

        tx.prepare_cached("DELETE FROM station_tags WHERE station_id = ?1")?
            .execute([id])?;
        for tag in &tags {
            tx.prepare_cached("INSERT OR IGNORE INTO tags(name) VALUES (?1)")?
                .execute([tag])?;
            tx.prepare_cached(
                "INSERT INTO station_tags(station_id, tag_id) \
                 SELECT ?1, id FROM tags WHERE name = ?2",
            )?
            .execute(params![id, tag])?;
        }

        tx.prepare_cached("DELETE FROM station_fts WHERE rowid = ?1")?
            .execute([id])?;
        tx.prepare_cached(
            "INSERT INTO station_fts(rowid, name, tags, country, languages) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?
        .execute(params![id, name, tags.join(" "), country, languages])?;
    }
    tx.commit()?;
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_memory;
    use crate::search::search;

    /// Two real stations from the live API (2026-08-03), keeping their data
    /// quirks: a tab-prefixed name, an empty tag list, null coordinates and a
    /// duplicate mixed-case tag added on top.
    const FIXTURE: &str = r#"[
      {"stationuuid":"db93a00f-9191-46ab-9e87-ec9b373b3eee","name":"\tArrow Classic Rock",
       "url":"http://stream.gal.io/arrow","url_resolved":"http://stream.gal.io/arrow",
       "homepage":"https://www.arrow.nl/","favicon":"","tags":"","country":"The Netherlands",
       "countrycode":"NL","state":"","language":"","votes":870,"codec":"MP3","bitrate":192,
       "hls":0,"lastcheckok":1,"clickcount":74,"clicktrend":74,"ssl_error":0,
       "geo_lat":52.0796,"geo_long":4.3038},
      {"stationuuid":"ffc0d701-f43b-4232-8be6-f7ff72add8ef","name":"Blasmusikradio mit Bernd",
       "url":"https://stream.laut.fm/blasmusikradio_mit_bernd",
       "url_resolved":"https://stream.laut.fm/blasmusikradio_mit_bernd",
       "homepage":"https://laut.fm/blasmusikradio_mit_bernd","favicon":"",
       "tags":"blasmusik,folk,marsch,polka, Folk ,","country":"Germany","countrycode":"DE",
       "state":"Bayern","language":"german","votes":258,"codec":"MP3","bitrate":128,"hls":0,
       "lastcheckok":1,"clickcount":27,"clicktrend":27,"ssl_error":1,
       "geo_lat":null,"geo_long":null}
    ]"#;

    fn fixture() -> Vec<RbStation> {
        serde_json::from_str(FIXTURE).expect("fixture parses")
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

    #[test]
    fn fixture_parses_with_partial_fields() {
        assert_eq!(fixture().len(), 2);
    }

    #[test]
    fn upsert_is_idempotent_and_normalizes() {
        let mut conn = open_memory().unwrap();
        let first = upsert_stations(&mut conn, &fixture()).unwrap();
        assert_eq!((first.inserted, first.updated, first.skipped), (2, 0, 0));
        let second = upsert_stations(&mut conn, &fixture()).unwrap();
        assert_eq!((second.inserted, second.updated), (0, 2));

        let name: String = conn
            .query_row(
                "SELECT name FROM stations WHERE uuid = 'db93a00f-9191-46ab-9e87-ec9b373b3eee'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(name, "Arrow Classic Rock");

        // "polka, Folk ," collapses to four tags with the duplicate gone.
        let tag_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM station_tags st \
                 JOIN stations s ON s.id = st.station_id WHERE s.uuid LIKE 'ffc0d701%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tag_count, 4);
    }

    #[test]
    fn search_matches_tags_names_and_prefixes() {
        let mut conn = open_memory().unwrap();
        upsert_stations(&mut conn, &fixture()).unwrap();

        let by_tag = search(&conn, "polka", 10).unwrap();
        assert_eq!(by_tag.len(), 1);
        assert_eq!(by_tag[0].name, "Blasmusikradio mit Bernd");
        assert_eq!(by_tag[0].tags, vec!["blasmusik", "folk", "marsch", "polka"]);

        let by_name = search(&conn, "classic rock", 10).unwrap();
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].name, "Arrow Classic Rock");

        let by_prefix = search(&conn, "blasmus", 10).unwrap();
        assert_eq!(by_prefix.len(), 1);
    }

    #[test]
    fn popularity_breaks_relevance_ties() {
        let mut conn = open_memory().unwrap();
        let pair = vec![
            station("uuid-quiet", "Jazz Radio", "jazz", 0),
            station("uuid-busy", "Jazz Radio", "jazz", 5000),
        ];
        upsert_stations(&mut conn, &pair).unwrap();
        let hits = search(&conn, "jazz", 10).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].uuid, "uuid-busy");
    }

    #[test]
    fn hostile_queries_do_not_error() {
        let mut conn = open_memory().unwrap();
        upsert_stations(&mut conn, &fixture()).unwrap();
        assert!(search(&conn, "jazz\" OR 1 --", 10).is_ok());
        assert!(search(&conn, "!!! ,,, ###", 10).unwrap().is_empty());
        assert!(search(&conn, "", 10).unwrap().is_empty());
    }
}
