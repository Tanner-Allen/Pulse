pub mod artist;
pub mod db;
pub mod decode;
pub mod dedupe;
pub mod discover;
pub mod eq;
mod limiter;
pub mod location;
pub mod song;
pub mod facets;
pub mod health;
pub mod icy;
pub mod ingest;
pub mod library;
pub mod musicbrainz;
pub mod normalize;
pub mod player;
pub mod playlist;
pub mod plays;
pub mod recommend;
pub mod search;
pub mod stream;
pub mod taste;
pub mod taxonomy;

pub use artist::{
    find_cached, genre_vector, matching_stations, resolve_and_store, similar_artists,
    songs_by_artists, Artist, HeardSong, SimilarArtist, StationMatch,
};
pub use db::{checkpoint, get_meta, open_db, open_memory, set_meta, stats, DbStats};
pub use dedupe::{collapse_duplicates, DedupeStats};
pub use facets::{classify_tags, decades, formats, stations_in_decade, Facet, FacetStats};
pub use health::{targets_for_health, Health, HealthResult, HealthStats, HealthSummary};
pub use ingest::{fetch_page, http_client, upsert_stations, IngestStats, RbStation, SERVERS};
pub use reqwest::blocking::Client as HttpClient;
pub use icy::{split_artist_title, IcyDemuxer, IcyMetadata};
pub use musicbrainz::{search_artist, ArtistMatch};
pub use decode::{file_cover, FileDecoder, FileTags};
pub use discover::{discover_artists, DiscoverBasis, DiscoveredArtist};
pub use eq::{EqHandle, EqSource, EQ_BANDS, EQ_GAIN_RANGE_DB};
pub use limiter::{LimiterSource, CEILING};
pub use location::{config_path, default_db_path, resolve_db_path, set_db_path};
pub use musicbrainz::{search_recording, RecordingMatch};
pub use song::{cached_facts, resolve_song, SongFacts};
pub use library::{local_artists, local_folders, local_tracks, recent_tracks, scan_root, LocalFolder, LocalTrack, ScanStats};
pub use player::{output_devices, play, play_file, record, record_file, Codec, FilePlayback, Playback};
pub use plays::{
    record_visits,
    map_observed_genres, ObservedMapStats,
    profile, resolve_pending, sweep, targets_for_sweep, Observation, ObservedGenre, StationProfile,
    SweepStats,
};
pub use recommend::{recommend, Recommendation, Sliders};
pub use search::{hidden_gems, search, Hit};
pub use taste::{profile as taste_profile, record_listen, Taste};
pub use stream::{stream_client, IcyStream, NowPlaying, StreamInfo};
pub use taxonomy::{
    ancestors, build_seed, children_with_counts, descendants, related_genres, embedded_seed, load_seed,
    map_station_tags, normalize_genre, resolve_genre, seed_to_json, shortest_path, station_count,
    MapStats, SeedStats, TaxonomySeed, ALIASES,
};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Data(String),
    /// The name was refused before anything was asked: it is a genre, not an
    /// artist. Its own variant because the answer is permanent — folded into
    /// the generic failure bucket it looked like a network problem, and 161
    /// names were re-refused on every resolve pass forever.
    #[error("\"{0}\" is a genre, not an artist — refusing to look it up")]
    NotAnArtist(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// UTC now as RFC 3339 seconds, e.g. "2026-08-03T21:04:05Z".
pub fn now_utc() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}
