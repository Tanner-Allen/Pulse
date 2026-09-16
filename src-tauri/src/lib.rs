//! Tauri commands over pulse-core.
//!
//! Thin by design: every decision that matters — ranking, taxonomy walks,
//! decoding — belongs in the library, where it is testable without a window.

mod artwork;
mod player_thread;

use std::sync::{Arc, Mutex};

use artwork::ArtCache;
use player_thread::{Command, PlayerHandle, PlayerState};
use serde::Serialize;
use tauri::{Manager, State};

struct Db(Mutex<rusqlite::Connection>);

/// Where the library lives, so work that must not hold the window's lock can
/// open its own connection.
struct DbPath(std::path::PathBuf);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StationDto {
    id: i64,
    name: String,
    country_code: Option<String>,
    codec: Option<String>,
    bitrate: Option<i64>,
    votes: i64,
    /// Tune-ins the directory has counted recently — the closest thing to
    /// "how many people actually listen to this".
    clicks: i64,
    tags: Vec<String>,
    /// Why this station is in the list — the explanation the design requires
    /// every result to carry.
    matched_genre: Option<String>,
    genre_exact: bool,
    /// Pulse knows this genre only from what the station was heard playing;
    /// the station never claimed it.
    observed_only: bool,
    /// Pulse could not reach this stream on repeated checks.
    unreachable: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GenreDto {
    name: String,
    stations: i64,
}

/// A station Pulse thinks the listener will like, and the argument for it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RecommendationDto {
    id: i64,
    name: String,
    country_code: Option<String>,
    bitrate: Option<i64>,
    votes: i64,
    /// Genres it shares with the profile.
    because: Vec<String>,
    /// Genres it brings that the profile does not have yet.
    new_to_you: Vec<String>,
}

/// What Pulse has worked out about the listener, shown back to them. The
/// profile is inferred, so it has to be inspectable and arguable.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TasteDto {
    /// Strongest genres, name and 0..1 weight.
    top: Vec<(String, f64)>,
    home_country: Option<String>,
    stations_counted: usize,
    listens_counted: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LibraryStats {
    stations: i64,
    genres: i64,
    countries: i64,
    classified: i64,
}

type Reply<T> = Result<T, String>;

fn to_dto(hit: pulse_core::Hit) -> StationDto {
    StationDto {
        id: hit.id,
        name: hit.name,
        country_code: hit.country_code,
        codec: hit.codec,
        bitrate: hit.bitrate,
        votes: hit.votes,
        clicks: hit.clicks,
        tags: hit.tags,
        matched_genre: hit.matched_genre,
        genre_exact: hit.genre_exact,
        observed_only: hit.observed_only,
        unreachable: hit.unreachable,
    }
}

#[tauri::command]
fn search(db: State<'_, Db>, query: String, limit: usize) -> Reply<Vec<StationDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let hits = pulse_core::search(&conn, &query, limit.clamp(1, 200)).map_err(|e| e.to_string())?;
    Ok(hits.into_iter().map(to_dto).collect())
}

/// Genres worth showing first: the ones with the most stations behind them,
/// because a browse tree whose branches are empty teaches nothing.
#[tauri::command]
fn top_genres(db: State<'_, Db>, limit: usize) -> Reply<Vec<GenreDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let mut stmt = conn
        .prepare(
            "SELECT g.name, COUNT(DISTINCT sg.station_id) n \
             FROM genres g JOIN station_genres sg ON sg.genre_id = g.id \
             GROUP BY g.id ORDER BY n DESC, g.name LIMIT ?1",
        )
        .map_err(|e| e.to_string())?;
    // Clamped high on purpose: the library sidebar lists every genre that
    // carries stations (957 today), not a curated top slice.
    let rows = stmt
        .query_map([limit.clamp(1, 2000) as i64], |r| {
            Ok(GenreDto {
                name: r.get(0)?,
                stations: r.get(1)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

#[tauri::command]
fn subgenres(db: State<'_, Db>, genre: String) -> Reply<Vec<GenreDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let Some((id, _)) = pulse_core::resolve_genre(&conn, &genre).map_err(|e| e.to_string())? else {
        return Ok(Vec::new());
    };
    let mut children =
        pulse_core::children_with_counts(&conn, id).map_err(|e| e.to_string())?;
    children.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(children
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(name, stations)| GenreDto { name, stations })
        .collect())
}

/// Onward paths from a genre: parents, then siblings, all with stations.
#[tauri::command]
fn related(db: State<'_, Db>, genre: String) -> Reply<Vec<GenreDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let rows = pulse_core::related_genres(&conn, &genre, 12).map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|(name, stations)| GenreDto { name, stations })
        .collect())
}

/// What a country actually broadcasts, biggest first — the onward path from
/// a country page.
#[tauri::command]
fn country_genres(db: State<'_, Db>, code: String) -> Reply<Vec<GenreDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let mut stmt = conn
        .prepare(
            "SELECT g.name, COUNT(DISTINCT sg.station_id) n \
             FROM station_genres sg \
             JOIN stations s ON s.id = sg.station_id \
             JOIN genres g ON g.id = sg.genre_id \
             WHERE s.country_code = ?1 AND s.canonical_id IS NULL \
             GROUP BY g.id ORDER BY n DESC, g.name LIMIT 16",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([code], |r| {
            Ok(GenreDto {
                name: r.get(0)?,
                stations: r.get(1)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out: Vec<GenreDto> = rows
        .collect::<Result<_, _>>()
        .map_err(|e: rusqlite::Error| e.to_string())?;
    // "radio" and "popular" say nothing about a country's sound.
    out.retain(|g| !pulse_core::taxonomy::is_umbrella_genre(&g.name));
    out.truncate(12);
    Ok(out)
}

/// Genres whose names contain the text, for the empty-results screen. A
/// search that finds nothing must still offer somewhere to go.
#[tauri::command]
fn suggest(db: State<'_, Db>, text: String) -> Reply<Vec<GenreDto>> {
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let mut stmt = conn
        .prepare(
            "SELECT g.name, COUNT(DISTINCT sg.station_id) n \
             FROM genres g JOIN station_genres sg ON sg.genre_id = g.id \
             WHERE g.name LIKE '%' || ?1 || '%' \
             GROUP BY g.id ORDER BY n DESC, g.name LIMIT 12",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([text], |r| {
            Ok(GenreDto {
                name: r.get(0)?,
                stations: r.get(1)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out: Vec<GenreDto> = rows
        .collect::<Result<_, _>>()
        .map_err(|e: rusqlite::Error| e.to_string())?;
    out.retain(|g| !pulse_core::taxonomy::is_umbrella_genre(&g.name));
    out.truncate(8);
    Ok(out)
}

/// Decades the library actually carries, newest first.
#[tauri::command]
fn decades(db: State<'_, Db>) -> Reply<Vec<GenreDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let rows = pulse_core::decades(&conn).map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|(name, stations)| GenreDto { name, stations })
        .collect())
}

/// Stations tagged with a decade, best first. The era facet folds "80s",
/// "80's", "1980s" and "80er" into one value, which is why this cannot be a
/// plain tag search.
#[tauri::command]
fn by_decade(db: State<'_, Db>, decade: String, limit: usize) -> Reply<Vec<StationDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT s.id, s.name, s.country_code, s.codec, s.bitrate, s.votes, \
                    s.click_count \
             FROM stations s \
             JOIN station_tags st ON st.station_id = s.id \
             JOIN tags t ON t.id = st.tag_id \
             WHERE t.facet = 'era' AND t.facet_value = ?1 AND s.canonical_id IS NULL \
             ORDER BY s.votes DESC LIMIT ?2",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![decade, limit.clamp(1, 200) as i64], |r| {
            Ok(StationDto {
                id: r.get(0)?,
                name: r.get(1)?,
                country_code: r.get(2)?,
                codec: r.get(3)?,
                bitrate: r.get(4)?,
                votes: r.get(5)?,
                clicks: r.get(6)?,
                tags: Vec::new(),
                matched_genre: None,
                genre_exact: false,
                observed_only: false,
                unreachable: false,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out: Vec<StationDto> = rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    attach_tags(&conn, &mut out)?;
    Ok(out)
}

/// Format categories with stations behind them: news, talk, sport…
#[tauri::command]
fn formats(db: State<'_, Db>) -> Reply<Vec<GenreDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let rows = pulse_core::formats(&conn).map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|(name, stations)| GenreDto { name, stations })
        .collect())
}

/// Stations in a format category, best first. "news", "noticias" and
/// "local news" all arrive here as the one category their tags folded into.
#[tauri::command]
fn by_format(db: State<'_, Db>, format: String, limit: usize) -> Reply<Vec<StationDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT s.id, s.name, s.country_code, s.codec, s.bitrate, s.votes, \
                    s.click_count \
             FROM stations s \
             JOIN station_tags st ON st.station_id = s.id \
             JOIN tags t ON t.id = st.tag_id \
             WHERE t.facet = 'format' AND t.facet_value = ?1 AND s.canonical_id IS NULL \
             ORDER BY s.votes DESC LIMIT ?2",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![format, limit.clamp(1, 200) as i64], |r| {
            Ok(StationDto {
                id: r.get(0)?,
                name: r.get(1)?,
                country_code: r.get(2)?,
                codec: r.get(3)?,
                bitrate: r.get(4)?,
                votes: r.get(5)?,
                clicks: r.get(6)?,
                tags: Vec::new(),
                matched_genre: None,
                genre_exact: false,
                observed_only: false,
                unreachable: false,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out: Vec<StationDto> = rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    attach_tags(&conn, &mut out)?;
    Ok(out)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CountryDto {
    code: String,
    name: String,
    stations: i64,
}

/// Countries with the most stations, for the library's second facet.
#[tauri::command]
fn countries(db: State<'_, Db>, limit: usize) -> Reply<Vec<CountryDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let mut stmt = conn
        .prepare(
            "SELECT country_code, MIN(country), COUNT(*) n FROM stations \
             WHERE country_code IS NOT NULL AND country IS NOT NULL \
             GROUP BY country_code ORDER BY n DESC LIMIT ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([limit.clamp(1, 250) as i64], |r| {
            Ok(CountryDto {
                code: r.get(0)?,
                name: r.get(1)?,
                stations: r.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

/// Stations from one country, best first.
#[tauri::command]
fn by_country(db: State<'_, Db>, code: String, limit: usize) -> Reply<Vec<StationDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let mut stmt = conn
        .prepare(
            "SELECT id, name, country_code, codec, bitrate, votes, click_count FROM stations \
             WHERE country_code = ?1 AND canonical_id IS NULL ORDER BY votes DESC LIMIT ?2",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![code, limit.clamp(1, 200) as i64], |r| {
            Ok(StationDto {
                id: r.get(0)?,
                name: r.get(1)?,
                country_code: r.get(2)?,
                codec: r.get(3)?,
                bitrate: r.get(4)?,
                votes: r.get(5)?,
                clicks: r.get(6)?,
                tags: Vec::new(),
                matched_genre: None,
                genre_exact: false,
                observed_only: false,
                unreachable: false,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out: Vec<StationDto> = rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    attach_tags(&conn, &mut out)?;
    Ok(out)
}

/// Save or unsave a station; returns whether it is now saved.
#[tauri::command]
fn toggle_favourite(db: State<'_, Db>, station_id: i64) -> Reply<bool> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let existing: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM favourites WHERE station_id = ?1",
            [station_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if existing > 0 {
        conn.execute("DELETE FROM favourites WHERE station_id = ?1", [station_id])
            .map_err(|e| e.to_string())?;
        Ok(false)
    } else {
        conn.execute(
            "INSERT INTO favourites (station_id, added_utc) VALUES (?1, ?2)",
            rusqlite::params![station_id, pulse_core::now_utc()],
        )
        .map_err(|e| e.to_string())?;
        Ok(true)
    }
}

/// Saved stations, most recently saved first.
#[tauri::command]
fn favourites(db: State<'_, Db>) -> Reply<Vec<StationDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let mut stmt = conn
        .prepare(
            "SELECT s.id, s.name, s.country_code, s.codec, s.bitrate, s.votes, s.click_count \
             FROM favourites f JOIN stations s ON s.id = f.station_id \
             ORDER BY f.added_utc DESC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok(StationDto {
                id: r.get(0)?,
                name: r.get(1)?,
                country_code: r.get(2)?,
                codec: r.get(3)?,
                bitrate: r.get(4)?,
                votes: r.get(5)?,
                clicks: r.get(6)?,
                tags: Vec::new(),
                matched_genre: None,
                genre_exact: false,
                observed_only: false,
                unreachable: false,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out: Vec<StationDto> = rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    attach_tags(&conn, &mut out)?;
    Ok(out)
}

/// The ids of every saved station, so the interface can mark rows without
/// asking about each one.
#[tauri::command]
fn favourite_ids(db: State<'_, Db>) -> Reply<Vec<i64>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let mut stmt = conn
        .prepare("SELECT station_id FROM favourites")
        .map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], |r| r.get(0)).map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

/// Excellent stations almost nobody listens to.
#[tauri::command]
fn gems(db: State<'_, Db>, genre: Option<String>, limit: usize) -> Reply<Vec<StationDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let hits = pulse_core::hidden_gems(&conn, genre.as_deref(), limit.clamp(1, 100))
        .map_err(|e| e.to_string())?;
    Ok(hits.into_iter().map(to_dto).collect())
}

#[tauri::command]
fn stats(db: State<'_, Db>) -> Reply<LibraryStats> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let s = pulse_core::stats(&conn).map_err(|e| e.to_string())?;
    Ok(LibraryStats {
        stations: s.stations,
        genres: s.genres,
        countries: s.countries,
        classified: s.stations_with_genre,
    })
}

/// The best-listened stations, for the opening screen. Ordered by votes rather
/// than clicks: clicks top out at 714 across the whole directory and carry
/// almost no signal.
#[tauri::command]
fn popular(db: State<'_, Db>, limit: usize) -> Reply<Vec<StationDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let mut stmt = conn
        .prepare(
            "SELECT id, name, country_code, codec, bitrate, votes, click_count FROM stations \
             WHERE bitrate >= 128 AND canonical_id IS NULL ORDER BY votes DESC LIMIT ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([limit.clamp(1, 100) as i64], |r| {
            Ok(StationDto {
                id: r.get(0)?,
                name: r.get(1)?,
                country_code: r.get(2)?,
                codec: r.get(3)?,
                bitrate: r.get(4)?,
                votes: r.get(5)?,
                clicks: r.get(6)?,
                tags: Vec::new(),
                matched_genre: None,
                genre_exact: false,
                observed_only: false,
                unreachable: false,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out: Vec<StationDto> = rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    attach_tags(&conn, &mut out)?;
    Ok(out)
}

/// One good station at random. Weighted toward quality rather than obscurity
/// for its own sake — a surprise that will not play is not a surprise.
#[tauri::command]
fn surprise(db: State<'_, Db>) -> Reply<Option<StationDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let found = conn
        .query_row(
            // Not just random: skip streams Pulse has failed to reach, and the
            // last twenty things played, so pressing it twice goes somewhere new.
            "SELECT id, name, country_code, codec, bitrate, votes, click_count FROM stations \
             WHERE bitrate >= 128 AND canonical_id IS NULL \
             AND health_fails < 2 \
             AND id IN (SELECT station_id FROM station_genres) \
             AND id NOT IN (SELECT station_id FROM listens ORDER BY id DESC LIMIT 20) \
             ORDER BY RANDOM() LIMIT 1",
            [],
            |r| {
                Ok(StationDto {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    country_code: r.get(2)?,
                    codec: r.get(3)?,
                    bitrate: r.get(4)?,
                    votes: r.get(5)?,
                    clicks: r.get(6)?,
                    tags: Vec::new(),
                    matched_genre: None,
                    genre_exact: false,
                    observed_only: false,
                    unreachable: false,
                })
            },
        )
        .map_err(|e| e.to_string())?;
    let mut one = vec![found];
    attach_tags(&conn, &mut one)?;
    Ok(one.pop())
}

fn attach_tags(conn: &rusqlite::Connection, stations: &mut [StationDto]) -> Reply<()> {
    let mut stmt = conn
        .prepare(
            "SELECT t.name FROM station_tags st JOIN tags t ON t.id = st.tag_id \
             WHERE st.station_id = ?1 ORDER BY t.name LIMIT 6",
        )
        .map_err(|e| e.to_string())?;
    for station in stations {
        let rows = stmt
            .query_map([station.id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        station.tags = rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A station's logo as a data URI, or `None` when it has none that works.
///
/// **`async` deliberately.** A plain `fn` command runs on the main thread, so
/// a list of eighty rows turned into eighty blocking HTTP fetches queued
/// behind each other on the thread that draws the window — artwork never
/// arrived and the interface stopped responding while it tried. The lookup is
/// cheap and stays here; the fetch goes to a blocking worker.
#[tauri::command]
async fn station_art(
    db: State<'_, Db>,
    art: State<'_, Arc<ArtCache>>,
    station_id: i64,
) -> Reply<Option<String>> {
    let favicon: Option<String> = {
        let conn = db.0.lock().map_err(|_| "database busy")?;
        conn.query_row(
            "SELECT favicon FROM stations WHERE id = ?1",
            [station_id],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?
    };
    let cache = Arc::clone(&art);
    tauri::async_runtime::spawn_blocking(move || cache.get(station_id, favicon.as_deref()))
        .await
        .map_err(|e| e.to_string())
}

/// One step of a route between two genres.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StepDto {
    genre: String,
    stations: i64,
}

/// Stations that play music like a given artist, and the argument for each.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SimilarDto {
    /// What MusicBrainz matched, which is not always what was typed.
    artist: String,
    country: Option<String>,
    /// The artist's sound as genre weights, strongest first.
    vector: Vec<StepDto>,
    stations: Vec<AffinityDto>,
    /// Artists whose vectors point the same way, cosine as a percentage.
    similar_artists: Vec<SimilarArtistDto>,
    /// Real songs by those artists, observed on air — never invented.
    songs: Vec<HeardSongDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SimilarArtistDto {
    name: String,
    /// 0..100.
    similarity: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HeardSongDto {
    artist: String,
    track: String,
    /// Distinct stations this exact song was heard on.
    stations: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AffinityDto {
    id: i64,
    name: String,
    country_code: Option<String>,
    bitrate: Option<i64>,
    votes: i64,
    /// 0..1, the share of the artist's sound this station covers.
    affinity: f64,
    /// The genres responsible — the explanation every result must carry.
    shared: Vec<String>,
}

/// Stations that play music like this artist.
///
/// An unknown name costs a MusicBrainz round trip, so the whole thing runs on
/// a blocking worker with its own connection rather than holding the lock the
/// window draws through. Same lesson as `station_art`, different symptom: here
/// it would be search freezing while a stranger's name is looked up.
#[tauri::command]
async fn similar(path: State<'_, DbPath>, name: String, limit: usize) -> Reply<Option<SimilarDto>> {
    let path = path.0.clone();
    let limit = limit.clamp(1, 100);
    tauri::async_runtime::spawn_blocking(move || {
        let mut conn = pulse_core::open_db(&path).map_err(|e| e.to_string())?;
        let client = pulse_core::http_client().map_err(|e| e.to_string())?;
        let Some(artist) = pulse_core::resolve_and_store(&mut conn, &client, &name)
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        let vector = pulse_core::genre_vector(&conn, artist.id).map_err(|e| e.to_string())?;
        let stations =
            pulse_core::matching_stations(&conn, artist.id, limit).map_err(|e| e.to_string())?;
        let similar = pulse_core::similar_artists(&conn, artist.id, 12).map_err(|e| e.to_string())?;
        let songs = pulse_core::songs_by_artists(
            &conn,
            &similar.iter().map(|a| a.artist_id).collect::<Vec<_>>(),
            10,
        )
        .map_err(|e| e.to_string())?;
        Ok(Some(SimilarDto {
            similar_artists: similar
                .into_iter()
                .map(|a| SimilarArtistDto {
                    name: a.name,
                    similarity: (a.similarity * 100.0).round() as i64,
                })
                .collect(),
            songs: songs
                .into_iter()
                .map(|s| HeardSongDto {
                    artist: s.artist,
                    track: s.track,
                    stations: s.stations,
                })
                .collect(),
            artist: artist.name,
            country: artist.country,
            vector: vector
                .into_iter()
                .take(8)
                .map(|(genre, w)| StepDto {
                    genre,
                    // The weight is 0..1; carry it as a percentage so the UI
                    // never has to know the scale.
                    stations: (w * 100.0).round() as i64,
                })
                .collect(),
            stations: stations
                .into_iter()
                .map(|m| AffinityDto {
                    id: m.station_id,
                    name: m.name,
                    country_code: m.country_code,
                    bitrate: m.bitrate,
                    votes: m.votes,
                    affinity: m.affinity,
                    shared: m.shared_genres,
                })
                .collect(),
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// What a station was actually heard playing, next to what it claims.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProfileDto {
    plays: i64,
    /// Plays whose artist MusicBrainz could identify — the evidence base.
    identified: i64,
    observed: Vec<ObservedDto>,
    /// Artists heard most often, strongest first.
    artists: Vec<String>,
    /// What the station SAYS it plays — shown against what was heard,
    /// because the difference is the product's whole argument.
    claimed: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ObservedDto {
    genre: String,
    /// Percent of identified plays, so the UI never has to know the scale.
    share: i64,
    /// Raw plays behind the share — the honest weight of the evidence.
    plays: i64,
}

/// The observed profile of whatever is playing. Empty until a station has been
/// swept enough times to have evidence, and the interface says so rather than
/// inventing a description.
#[tauri::command]
fn station_profile(db: State<'_, Db>, station_id: i64) -> Reply<ProfileDto> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let p = pulse_core::profile(&conn, station_id).map_err(|e| e.to_string())?;
    Ok(ProfileDto {
        plays: p.plays,
        identified: p.identified,
        observed: p
            .observed
            .into_iter()
            .take(6)
            .map(|o| ObservedDto {
                genre: o.name,
                share: (o.share * 100.0).round() as i64,
                plays: o.plays,
            })
            .collect(),
        artists: p.top_artists.into_iter().take(6).map(|(n, _)| n).collect(),
        claimed: p.claimed.into_iter().take(6).collect(),
    })
}

/// What a local file says about itself — read from its tags, fast, offline.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FileIdentityDto {
    artist: Option<String>,
    title: Option<String>,
    album: Option<String>,
    duration_secs: Option<f64>,
}

/// Identify a dropped file by its own tags. No network, no guessing: a file
/// with no artist tag returns exactly that, and the interface says so.
#[tauri::command]
async fn identify_file(path: String) -> Reply<FileIdentityDto> {
    tauri::async_runtime::spawn_blocking(move || {
        let (_, tags) = pulse_core::FileDecoder::open(std::path::Path::new(&path))
            .map_err(|e| e.to_string())?;
        Ok(FileIdentityDto {
            artist: tags.artist,
            title: tags.title,
            album: tags.album,
            duration_secs: tags.duration_secs,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Play a local file. The sink lives on the player thread (it is not `Send`
/// on Windows), so this is a message, not a call.
#[tauri::command]
fn play_local_file(
    db: State<'_, Db>,
    player: State<'_, PlayerHandle>,
    path: String,
    queue: Option<Vec<String>>,
) -> Reply<()> {
    // Starting a file ends a radio sitting exactly the way starting another
    // station does; skipping this here silently discarded the listening
    // history for every radio-to-music transition.
    end_session(&db, &player);
    player.send(Command::PlayFile {
        path: std::path::PathBuf::from(path),
        // The list the track was picked from, so the playlist plays on. A
        // dropped file sends none and stops after itself, which is right.
        queue: queue
            .unwrap_or_default()
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect(),
    });
    Ok(())
}

/// Step through the playing playlist. Distinct from the radio transport:
/// there Next means the listening queue or a fresh discovery, here it means
/// the next song in the order the listener is already in.
#[tauri::command]
fn next_file(player: State<'_, PlayerHandle>) -> Reply<()> {
    player.send(Command::NextFile);
    Ok(())
}

#[tauri::command]
fn prev_file(player: State<'_, PlayerHandle>) -> Reply<()> {
    player.send(Command::PrevFile);
    Ok(())
}

/// Everything known about one song, for the detail panel.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SongDto {
    artist: String,
    title: String,
    length_secs: Option<f64>,
    earliest_release: Option<String>,
    earliest_date: Option<String>,
    release_type: Option<String>,
    release_count: i64,
    /// Null when MusicBrainz was asked and had nothing — the panel says so
    /// rather than showing an empty frame that could mean either.
    mbid: Option<String>,
    /// Pulse's own evidence, which needs no provider.
    heard_on_stations: i64,
    first_heard: Option<String>,
    last_heard: Option<String>,
    /// The artist's sound, when Pulse has already met them. Cache only.
    artist_genres: Vec<StepDto>,
}

fn song_dto(facts: pulse_core::SongFacts, artist_genres: Vec<StepDto>) -> SongDto {
    SongDto {
        artist: facts.artist,
        title: facts.title,
        length_secs: facts.length_secs,
        earliest_release: facts.earliest_release,
        earliest_date: facts.earliest_date,
        release_type: facts.release_type,
        release_count: facts.release_count,
        mbid: facts.mbid,
        heard_on_stations: facts.heard_on_stations,
        first_heard: facts.first_heard,
        last_heard: facts.last_heard,
        artist_genres,
    }
}

/// What is known about a song, asking MusicBrainz only if nobody has yet.
///
/// One request at most, and only for a song the listener actually opened —
/// the answer is then cached forever, so the panel is instant every time
/// after. Off the main thread because that one request costs a second.
#[tauri::command]
async fn song_info(
    db: State<'_, Db>,
    db_path: State<'_, DbPath>,
    artist: String,
    title: String,
) -> Reply<Option<SongDto>> {
    // The cached answer first, on the shared connection: no network, no wait.
    {
        let conn = db.0.lock().map_err(|_| "database busy")?;
        if let Some(facts) = pulse_core::cached_facts(&conn, &artist, &title).map_err(|e| e.to_string())? {
            let genres = artist_vector_rows(&conn, &facts.artist).map_err(|e| e.to_string())?;
            return Ok(Some(song_dto(facts, genres)));
        }
    }

    let path = db_path.0.clone();
    tauri::async_runtime::spawn_blocking(move || -> Reply<Option<SongDto>> {
        // Its own connection: the lookup holds it for the length of a network
        // round trip, and the interface must stay answerable meanwhile.
        let conn = pulse_core::open_db(&path).map_err(|e| e.to_string())?;
        let client = pulse_core::http_client().map_err(|e| e.to_string())?;
        let Some(facts) = pulse_core::resolve_song(&conn, &client, &artist, &title).map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        let genres = artist_vector_rows(&conn, &facts.artist).map_err(|e| e.to_string())?;
        Ok(Some(song_dto(facts, genres)))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The artist's genre vector from cache, or nothing. Never a lookup: the
/// song panel already spent its one request on the recording.
fn artist_vector_rows(
    conn: &rusqlite::Connection,
    artist: &str,
) -> pulse_core::Result<Vec<StepDto>> {
    let Some(found) = pulse_core::find_cached(conn, artist)? else {
        return Ok(Vec::new());
    };
    Ok(pulse_core::genre_vector(conn, found.id)?
        .into_iter()
        .take(5)
        .map(|(genre, weight)| StepDto {
            genre,
            stations: (weight * 100.0).round() as i64,
        })
        .collect())
}

/// Seek within the playing file. Radio ignores this.
#[tauri::command]
fn seek(player: State<'_, PlayerHandle>, seconds: f64) -> Reply<()> {
    player.send(Command::Seek(seconds));
    Ok(())
}

/// Every output device on the machine, default first, by OS name.
#[tauri::command]
fn output_devices() -> Reply<Vec<String>> {
    Ok(pulse_core::output_devices())
}

/// Route audio to this device; `None` returns to the system default. What is
/// playing restarts there — a file keeps its position, a station re-dials.
#[tauri::command]
fn set_device(player: State<'_, PlayerHandle>, device: Option<String>) -> Reply<()> {
    player.send(Command::SetDevice(device));
    Ok(())
}

/// Hold the playing file, keeping its place and its queue. Stop is a
/// different verb: it ends the sitting and forgets the playlist.
#[tauri::command]
fn set_paused(player: State<'_, PlayerHandle>, paused: bool) -> Reply<()> {
    player.send(Command::SetPaused(paused));
    Ok(())
}

#[tauri::command]
fn set_eq_gain(player: State<'_, PlayerHandle>, band: usize, db: f32) -> Reply<()> {
    player.send(Command::SetEqGain { band, db });
    Ok(())
}

#[tauri::command]
fn set_eq_enabled(player: State<'_, PlayerHandle>, on: bool) -> Reply<()> {
    player.send(Command::SetEqEnabled(on));
    Ok(())
}

// ---- the local library and the SoundCloud downloader (Phase 7) --------

/// Where the SoundCloud downloader keeps its archive, offered as a default
/// on first run and stored in `meta` so it stays editable.
const SOUNDCLOUD_DOWNLOADS: &str = r"D:\Workspace\Dev\Python\Soundcloud-Downloader\downloads";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MusicSourcesDto {
    roots: Vec<String>,
    soundcloud_root: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalTrackDto {
    id: i64,
    path: String,
    folder: String,
    artist: Option<String>,
    title: Option<String>,
    album: Option<String>,
    duration_secs: Option<f64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalFolderDto {
    name: String,
    tracks: i64,
    /// The folder's cover.jpg as a data URL — the CSP allows no file URLs.
    cover: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScanReportDto {
    root: String,
    seen: usize,
    added: usize,
    updated: usize,
    removed: usize,
    unreadable: usize,
    /// Set when this root could not be scanned; the others still were. An
    /// unplugged drive must not stop the SoundCloud archive from indexing.
    error: Option<String>,
}

/// `scan_root` writes `local_tracks.root` as `Path::canonicalize()` — on
/// Windows that is the `\\?\`-prefixed extended form, not the plain string a
/// human types. Every root this module hands back must go through the same
/// call, or the exact-match filter in `local_tracks`/`local_folders` never
/// matches its own data. Falls back to the plain string so a folder that has
/// since been moved or unmounted degrades to "shows nothing" rather than
/// erroring the whole sources call.
fn canonical_root(path: &str) -> String {
    std::path::Path::new(path)
        .canonicalize()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| path.to_string())
}

/// Two roots overlap when one contains the other (or they are the same
/// folder). `local_tracks.path` is unique, so an overlapped file belongs to
/// exactly one root — whichever scanned last — which makes every per-root
/// view of the other a lie. One folder, one owner.
fn roots_overlap(a: &str, b: &str) -> bool {
    let a = a.trim_end_matches(['\\', '/']).to_ascii_lowercase();
    let b = b.trim_end_matches(['\\', '/']).to_ascii_lowercase();
    a == b
        || a.starts_with(&format!("{b}\\"))
        || b.starts_with(&format!("{a}\\"))
}

fn read_roots(conn: &rusqlite::Connection) -> (Vec<String>, Option<String>) {
    let roots: Vec<String> = pulse_core::get_meta(conn, "music_roots")
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default();
    let sc = match pulse_core::get_meta(conn, "soundcloud_root").ok().flatten() {
        Some(v) if v.is_empty() => None,
        // Re-canonicalized even when it came from meta: an already-persisted
        // value can predate this fix, and self-healing it here is simpler
        // than a migration for one string.
        Some(v) => Some(canonical_root(&v)),
        // First run: offer the downloader's archive when it exists.
        None => std::path::Path::new(SOUNDCLOUD_DOWNLOADS)
            .is_dir()
            .then(|| canonical_root(SOUNDCLOUD_DOWNLOADS)),
    };
    (roots, sc)
}

#[tauri::command]
fn music_sources(db: State<'_, Db>) -> Reply<MusicSourcesDto> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let (roots, soundcloud_root) = read_roots(&conn);
    // Persist the detected default so it shows up in `meta` for editing.
    if let Some(sc) = &soundcloud_root {
        let _ = pulse_core::set_meta(&conn, "soundcloud_root", sc);
    }
    Ok(MusicSourcesDto {
        roots,
        soundcloud_root,
    })
}

#[tauri::command]
fn add_music_root(db: State<'_, Db>, path: String) -> Reply<Vec<String>> {
    let dir = std::path::PathBuf::from(path.trim());
    if !dir.is_dir() {
        return Err(format!("{} is not a folder Pulse can see", dir.display()));
    }
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let (mut roots, sc) = read_roots(&conn);
    let canon = dir
        .canonicalize()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    // Reject overlap instead of discovering it later as data corruption:
    // a file under two roots belongs to whichever scanned last, so every
    // per-root view of the other becomes permanently wrong.
    for existing in roots.iter().chain(sc.iter()) {
        if roots_overlap(&canon, existing) && &canon != existing {
            return Err(format!(
                "that folder overlaps {existing} — one folder, one owner. \
                 Add the outermost folder you want indexed, once."
            ));
        }
    }
    if !roots.contains(&canon) {
        roots.push(canon);
        pulse_core::set_meta(&conn, "music_roots", &serde_json::to_string(&roots).unwrap())
            .map_err(|e| e.to_string())?;
    }
    Ok(roots)
}

#[tauri::command]
fn remove_music_root(db: State<'_, Db>, path: String) -> Reply<Vec<String>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let (mut roots, sc) = read_roots(&conn);
    let canon = canonical_root(&path);
    roots.retain(|r| r != &path && r != &canon);
    pulse_core::set_meta(&conn, "music_roots", &serde_json::to_string(&roots).unwrap())
        .map_err(|e| e.to_string())?;
    // The index rows for a removed root go too — the files are not gone,
    // but the listener said this folder is no longer part of the library.
    // Unless the SoundCloud archive owns those same rows: dropping the chip
    // must never gut the SoundCloud section, which reads them by this key.
    let sc_owns = sc.as_deref().is_some_and(|sc| roots_overlap(sc, &canon));
    if !sc_owns {
        conn.execute("DELETE FROM local_tracks WHERE root = ?1", [&canon])
            .map_err(|e| e.to_string())?;
    }
    Ok(roots)
}

/// Scan every configured root. Slow (it probes new files for tags), so it
/// runs on a blocking worker with its own connection — never on the lock the
/// window draws through.
#[tauri::command]
async fn scan_music(path: State<'_, DbPath>) -> Reply<Vec<ScanReportDto>> {
    let db_path = path.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut conn = pulse_core::open_db(&db_path).map_err(|e| e.to_string())?;
        let (roots, sc) = read_roots(&conn);
        let mut all: Vec<String> = roots;
        if let Some(sc) = sc {
            all.push(sc);
        }
        let mut out = Vec::new();
        for root in all {
            match pulse_core::scan_root(&mut conn, std::path::Path::new(&root)) {
                Ok(stats) => out.push(ScanReportDto {
                    root,
                    seen: stats.seen,
                    added: stats.added,
                    updated: stats.updated,
                    removed: stats.removed,
                    unreadable: stats.unreadable,
                    error: None,
                }),
                // Report and continue: one dead root must not abort the rest.
                Err(e) => out.push(ScanReportDto {
                    root,
                    seen: 0,
                    added: 0,
                    updated: 0,
                    removed: 0,
                    unreadable: 0,
                    error: Some(e.to_string()),
                }),
            }
        }
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn local_tracks_list(
    db: State<'_, Db>,
    root: Option<String>,
    folder: Option<String>,
    query: Option<String>,
    limit: usize,
) -> Reply<Vec<LocalTrackDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let rows = pulse_core::local_tracks(
        &conn,
        root.as_deref(),
        folder.as_deref(),
        query.as_deref().filter(|q| !q.trim().is_empty()),
        limit.clamp(1, 5000),
    )
    .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|t| LocalTrackDto {
            id: t.id,
            path: t.path,
            folder: t.folder,
            artist: t.artist,
            title: t.title,
            album: t.album,
            duration_secs: t.duration_secs,
        })
        .collect())
}

#[tauri::command]
fn local_folders_list(db: State<'_, Db>, root: String) -> Reply<Vec<LocalFolderDto>> {
    use base64::Engine as _;
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let folders = pulse_core::local_folders(&conn, &root).map_err(|e| e.to_string())?;
    Ok(folders
        .into_iter()
        .map(|f| LocalFolderDto {
            name: f.name,
            tracks: f.tracks,
            cover: f.cover_path.and_then(|p| {
                let bytes = std::fs::read(&p).ok()?;
                // A playlist cover is a thumbnail; a multi-megabyte one is
                // not worth shipping into the webview as base64.
                (bytes.len() <= 512 * 1024).then(|| {
                    format!(
                        "data:image/jpeg;base64,{}",
                        base64::engine::general_purpose::STANDARD.encode(&bytes)
                    )
                })
            }),
        })
        .collect())
}

/// Build a command for the downloader's CLI with a UTF-8 child environment.
///
/// CREATE_NO_WINDOW means the child has no console, so Python falls back to
/// the ANSI code page (cp1252 here) for stdout. The archive's playlist names
/// carry emoji, and `rich` died mid-table with UnicodeEncodeError the first
/// time this was used for real — taking the whole command with it, which for
/// `sync` would mean a dead run rather than a garbled line.
fn downloader_command(dir: std::path::PathBuf, args: &[String]) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut cmd = std::process::Command::new("python");
    cmd.args(args)
        .current_dir(dir)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        // rich renders boxes and colour for a terminal; this output lands in
        // a <pre>, so ask for the plain form rather than stripping escapes.
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd
}

/// One shelf entry for the Artists row of the Music home.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalArtistDto {
    name: String,
    tracks: i64,
}

#[tauri::command]
fn local_artists_list(db: State<'_, Db>, limit: usize) -> Reply<Vec<LocalArtistDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let rows = pulse_core::local_artists(&conn, limit.clamp(1, 100)).map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|(name, tracks)| LocalArtistDto { name, tracks })
        .collect())
}

#[tauri::command]
fn recent_tracks_list(db: State<'_, Db>, limit: usize) -> Reply<Vec<LocalTrackDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let rows = pulse_core::recent_tracks(&conn, limit.clamp(1, 100)).map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|t| LocalTrackDto {
            id: t.id,
            path: t.path,
            folder: t.folder,
            artist: t.artist,
            title: t.title,
            album: t.album,
            duration_secs: t.duration_secs,
        })
        .collect())
}

/// Discovery seeded by the listener's own files: artists whose sound the
/// library points at but does not hold, and real on-air songs by them. The
/// basis (how many library artists were recognisable) rides along so the
/// interface can be honest about how much evidence stands behind it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DiscoveryDto {
    local_artists: usize,
    recognised: usize,
    artists: Vec<DiscoveredArtistDto>,
    songs: Vec<HeardSongDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DiscoveredArtistDto {
    name: String,
    because: Vec<String>,
}

#[tauri::command]
async fn discover_music(path: State<'_, DbPath>, limit: usize) -> Reply<DiscoveryDto> {
    let db_path = path.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = pulse_core::open_db(&db_path).map_err(|e| e.to_string())?;
        let (found, basis) =
            pulse_core::discover_artists(&conn, limit.clamp(1, 50)).map_err(|e| e.to_string())?;
        let ids: Vec<i64> = found.iter().map(|f| f.artist_id).collect();
        let songs = pulse_core::songs_by_artists(&conn, &ids, 20).map_err(|e| e.to_string())?;
        Ok(DiscoveryDto {
            local_artists: basis.local_artists,
            recognised: basis.recognised,
            artists: found
                .into_iter()
                .map(|f| DiscoveredArtistDto {
                    name: f.name,
                    because: f.because,
                })
                .collect(),
            songs: songs
                .into_iter()
                .map(|s| HeardSongDto {
                    artist: s.artist,
                    track: s.track,
                    stations: s.stations,
                })
                .collect(),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A track's own embedded artwork as a data URL, with the folder's
/// cover.jpg as the caller-side fallback. On a blocking worker: probing a
/// file is disk I/O and must not ride the lock the window draws through.
#[tauri::command]
async fn track_art(path: String) -> Reply<Option<String>> {
    use base64::Engine as _;
    tauri::async_runtime::spawn_blocking(move || {
        let Ok(Some((mime, bytes))) =
            pulse_core::file_cover(std::path::Path::new(&path))
        else {
            return Ok(None);
        };
        // An embedded cover is a thumbnail; refuse to ship megabytes of
        // base64 into the webview for one card.
        if bytes.len() > 1_500_000 {
            return Ok(None);
        }
        Ok(Some(format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        )))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A cached artist's sound, for the local-file analysis panel. Cache ONLY:
/// this renders during playback and must never cost a network round trip —
/// an artist Pulse has not met yet simply shows nothing, as asked.
#[tauri::command]
fn artist_vector_cached(db: State<'_, Db>, name: String) -> Reply<Option<Vec<StepDto>>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let Some(artist) = pulse_core::find_cached(&conn, &name).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let vector = pulse_core::genre_vector(&conn, artist.id).map_err(|e| e.to_string())?;
    if vector.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        vector
            .into_iter()
            .take(6)
            .map(|(genre, w)| StepDto {
                genre,
                stations: (w * 100.0).round() as i64,
            })
            .collect(),
    ))
}

/// For a station with no usable logo: what it was last heard playing, so the
/// fallback mark can be built from the station's actual sound instead of the
/// first letter of its name.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StationBadgeDto {
    /// Top observed genre — picks the glyph.
    genre: Option<String>,
    /// Most recently heard artist — picks the hue.
    artist: Option<String>,
}

#[tauri::command]
fn station_badge(db: State<'_, Db>, station_id: i64) -> Reply<StationBadgeDto> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    // The heard genres themselves, weighted the way the now-playing panel
    // weights them -- `station_genres` records only THAT a genre was observed,
    // with no share, so ordering by its columns picked alphabetically while
    // claiming to pick the top one. The mark has to come from the evidence it
    // says it comes from.
    let genre: Option<String> = conn
        .query_row(
            "SELECT g.name FROM plays p \
             JOIN artist_genres ag ON ag.artist_id = p.artist_id \
             JOIN genres g ON g.id = ag.genre_id \
             WHERE p.station_id = ?1 \
             GROUP BY g.id ORDER BY SUM(ag.weight) DESC, g.name LIMIT 1",
            [station_id],
            |r| r.get(0),
        )
        .ok();
    let artist: Option<String> = conn
        .query_row(
            "SELECT COALESCE(a.name, p.artist_name) FROM plays p \
             LEFT JOIN artists a ON a.id = p.artist_id \
             WHERE p.station_id = ?1 \
             ORDER BY p.observed_utc DESC, p.id DESC LIMIT 1",
            [station_id],
            |r| r.get(0),
        )
        .ok()
        .flatten();
    Ok(StationBadgeDto { genre, artist })
}

/// The downloader's own tool directory: its archive lives at
/// `<tool>/downloads`, so the tool is the archive's parent.
fn downloader_dir(sc_root: &str) -> Option<std::path::PathBuf> {
    let dir = std::path::Path::new(sc_root).parent()?.to_path_buf();
    dir.join("main.py").is_file().then_some(dir)
}

/// `python main.py status` — read-only and safe anytime, per the
/// downloader's own README. Captured, not streamed: it prints a snapshot.
#[tauri::command]
async fn sc_status(db_path: State<'_, DbPath>) -> Reply<String> {
    let db_path = db_path.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let conn = pulse_core::open_db(&db_path).map_err(|e| e.to_string())?;
        let (_, sc) = read_roots(&conn);
        let sc = sc.ok_or("no SoundCloud archive configured")?;
        let dir = downloader_dir(&sc).ok_or("main.py not found next to the archive")?;
        let out = downloader_command(
            dir,
            &["main.py".to_string(), "status".to_string()],
        )
        .output()
        .map_err(|e| format!("could not run python: {e}"))?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        // A crash inside the tool still has something to say; showing only
        // stdout would leave the panel blank and the reason invisible.
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            if !err.trim().is_empty() {
                text.push('\n');
                text.push_str(&err);
            }
        }
        Ok(text)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Fire-and-forget actions on the downloader's own CLI. The Python tool
/// keeps owning auth, DRM accounting and verification; Pulse just presses
/// its buttons.
#[tauri::command]
fn sc_run(db: State<'_, Db>, action: String, arg: Option<String>) -> Reply<()> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let (_, sc) = read_roots(&conn);
    drop(conn);
    let sc = sc.ok_or("no SoundCloud archive configured")?;
    let dir = downloader_dir(&sc).ok_or("main.py not found next to the archive")?;
    let mut args = vec!["main.py".to_string()];
    match action.as_str() {
        "sync" => args.push("sync".into()),
        "download" => {
            let target = arg.filter(|a| !a.trim().is_empty()).ok_or("nothing to download")?;
            args.push("download".into());
            args.push(target);
        }
        other => return Err(format!("unknown action \"{other}\"")),
    }
    downloader_command(dir, &args)
        .spawn()
        .map_err(|e| format!("could not start python: {e}"))?;
    Ok(())
}

/// A route between two genres through the taxonomy graph.
#[tauri::command]
fn journey(db: State<'_, Db>, from: String, to: String) -> Reply<Vec<StepDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let Some((from_id, _)) = pulse_core::resolve_genre(&conn, &from).map_err(|e| e.to_string())?
    else {
        return Err(format!("\"{from}\" is not a genre Pulse knows"));
    };
    let Some((to_id, _)) = pulse_core::resolve_genre(&conn, &to).map_err(|e| e.to_string())? else {
        return Err(format!("\"{to}\" is not a genre Pulse knows"));
    };
    let Some(path) = pulse_core::shortest_path(&conn, from_id, to_id).map_err(|e| e.to_string())?
    else {
        return Ok(Vec::new());
    };
    path.into_iter()
        .map(|genre| {
            let stations = match pulse_core::resolve_genre(&conn, &genre) {
                Ok(Some((id, _))) => pulse_core::station_count(&conn, id).unwrap_or(0),
                _ => 0,
            };
            Ok(StepDto { genre, stations })
        })
        .collect()
}

#[tauri::command]
fn taste(db: State<'_, Db>) -> Reply<TasteDto> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let taste = pulse_core::taste_profile(&conn).map_err(|e| e.to_string())?;
    Ok(TasteDto {
        top: taste.top,
        home_country: taste.home_country,
        stations_counted: taste.stations_counted,
        listens_counted: taste.listens_counted,
    })
}

/// The "For You" shelf. Empty until the listener has actually listened —
/// the interface says so rather than being filled with popular stations.
#[tauri::command]
fn for_you(
    db: State<'_, Db>,
    popularity: f64,
    adventure: f64,
    reach: f64,
    limit: usize,
) -> Reply<Vec<RecommendationDto>> {
    let conn = db.0.lock().map_err(|_| "database busy")?;
    let taste = pulse_core::taste_profile(&conn).map_err(|e| e.to_string())?;
    let sliders = pulse_core::Sliders {
        popularity,
        adventure,
        reach,
    };
    let recs =
        pulse_core::recommend(&conn, &taste, sliders, limit).map_err(|e| e.to_string())?;
    Ok(recs
        .into_iter()
        .map(|r| RecommendationDto {
            id: r.station_id,
            name: r.name,
            country_code: r.country_code,
            bitrate: r.bitrate,
            votes: r.votes,
            because: r.because,
            new_to_you: r.new_to_you,
        })
        .collect())
}

/// Write the sitting that is ending to the listening history.
///
/// This is the only source of taste data Pulse has, so it runs on every path
/// that ends a session — switching station, stopping, and quitting. A failure
/// here must never block playback: losing one row costs a little accuracy,
/// refusing to play costs the app.
fn end_session(db: &Db, player: &PlayerHandle) {
    let Some((station_id, seconds)) = player.take_session() else {
        return;
    };
    if let Ok(conn) = db.0.lock() {
        let _ = pulse_core::record_listen(&conn, station_id, seconds);
    }
}

#[tauri::command]
fn play(db: State<'_, Db>, player: State<'_, PlayerHandle>, station_id: i64) -> Reply<()> {
    let (name, country_code, url): (String, Option<String>, String) = {
        let conn = db.0.lock().map_err(|_| "database busy")?;
        conn.query_row(
            "SELECT name, country_code, stream_url FROM stations WHERE id = ?1",
            [station_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| e.to_string())?
    };
    // Before dialling the next station, the last one's sitting is history.
    end_session(&db, &player);
    player.send(Command::Play {
        station_id,
        name,
        country_code,
        url,
    });
    Ok(())
}

#[tauri::command]
fn stop(db: State<'_, Db>, player: State<'_, PlayerHandle>) -> Reply<()> {
    end_session(&db, &player);
    player.send(Command::Stop);
    Ok(())
}

#[tauri::command]
fn set_volume(player: State<'_, PlayerHandle>, volume: f32) -> Reply<()> {
    player.send(Command::SetVolume(volume));
    Ok(())
}

/// Polled by the interface. Cheap: a clone of a small struct behind a mutex.
#[tauri::command]
fn player_state(player: State<'_, PlayerHandle>) -> PlayerState {
    player.snapshot()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            // One resolver, shared with the CLI. This used to compute its own
            // answer from Tauri's app-data directory while the CLI computed a
            // different one from the working directory -- so the app opened an
            // empty schema and truthfully reported "The library is empty"
            // about a database nobody meant to open.
            let path = pulse_core::resolve_db_path(None)?;
            let conn = pulse_core::open_db(&path)?;
            let art_dir = app
                .path()
                .app_data_dir()
                .map(|d| artwork::dir_for(&d))
                .unwrap_or_else(|_| std::path::PathBuf::from("data/art"));
            // A fresh install has an empty library; the interface says so
            // rather than pretending to have found nothing.
            app.manage(Db(Mutex::new(conn)));
            app.manage(DbPath(path));
            app.manage(Arc::new(ArtCache::new(art_dir)));
            app.manage(PlayerHandle::spawn());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            search,
            top_genres,
            subgenres,
            related,
            country_genres,
            suggest,
            decades,
            by_decade,
            formats,
            by_format,
            countries,
            by_country,
            toggle_favourite,
            favourites,
            favourite_ids,
            stats,
            popular,
            gems,
            surprise,
            taste,
            similar,
            journey,
            station_profile,
            identify_file,
            play_local_file,
            next_file,
            prev_file,
            song_info,
            seek,
            set_paused,
            output_devices,
            set_device,
            set_eq_gain,
            set_eq_enabled,
            music_sources,
            add_music_root,
            remove_music_root,
            scan_music,
            local_tracks_list,
            local_folders_list,
            local_artists_list,
            recent_tracks_list,
            discover_music,
            track_art,
            artist_vector_cached,
            station_badge,
            sc_status,
            sc_run,
            for_you,
            station_art,
            play,
            stop,
            set_volume,
            player_state
        ])
        .build(tauri::generate_context!())
        .expect("error while building Pulse")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                // Quitting mid-song is the normal way to end a session, so it
                // has to count. Then flush the WAL: this database is the
                // product, and it must not depend on an un-checkpointed log.
                let db = app.state::<Db>();
                end_session(&db, &app.state::<PlayerHandle>());
                if let Ok(conn) = db.0.lock() {
                    let _ = pulse_core::checkpoint(&conn);
                };
            }
        });
}
