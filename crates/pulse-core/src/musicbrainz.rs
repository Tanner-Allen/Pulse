//! MusicBrainz lookups.
//!
//! The service allows **one request per second** and blocks clients without a
//! contact User-Agent, so everything here is slow by design and belongs in a
//! background pipeline, never on a user's click path.

use std::time::Duration;

use serde::Deserialize;

use crate::Result;

/// Minimum gap between requests. MusicBrainz enforces this; exceeding it gets
/// the application blocked rather than throttled.
pub const RATE_LIMIT: Duration = Duration::from_millis(1100);

/// How many times a transient failure — a 503, or a connection that never
/// landed — is re-asked before the name is given up on for this run. Three
/// doublings from the rate limit is ~8s of patience per name: enough to ride
/// out a busy minute, short of stalling a 14,000-name pass.
const SERVICE_RETRIES: u32 = 3;

const ARTIST_SEARCH: &str = "https://musicbrainz.org/ws/2/artist";
const RECORDING_SEARCH: &str = "https://musicbrainz.org/ws/2/recording";

#[derive(Debug, Clone)]
pub struct ArtistMatch {
    pub mbid: String,
    pub name: String,
    /// MusicBrainz's own 0–100 confidence in the match.
    pub score: u8,
    pub country: Option<String>,
    pub disambiguation: Option<String>,
    /// Community tags with their vote counts, strongest first. The counts
    /// matter: the API does **not** return these in any meaningful order, so
    /// treating array position as importance makes Tool a rock band instead of
    /// a progressive metal one.
    pub tags: Vec<(String, i32)>,
}

/// One recording, as MusicBrainz holds it. Facts only: everything here is
/// something the service said about this specific recording.
#[derive(Debug, Clone)]
pub struct RecordingMatch {
    pub mbid: String,
    /// The credited artist, which may differ from the string asked about.
    pub artist: String,
    pub title: String,
    pub length_secs: Option<f64>,
    /// The earliest-dated release carrying it, and that release's own date.
    /// Not "the release date" — a recording sits on many, and picking one
    /// would be a judgement dressed as a fact.
    pub earliest_release: Option<String>,
    pub earliest_date: Option<String>,
    pub release_type: Option<String>,
    pub release_count: i64,
}

#[derive(Deserialize)]
struct RecordingSearchResponse {
    #[serde(default)]
    recordings: Vec<RecordingJson>,
}

#[derive(Deserialize)]
struct RecordingJson {
    id: String,
    title: String,
    #[serde(default)]
    score: u32,
    /// Milliseconds, and frequently absent.
    #[serde(default)]
    length: Option<u64>,
    #[serde(default, rename = "artist-credit")]
    artist_credit: Vec<ArtistCreditJson>,
    #[serde(default)]
    releases: Vec<ReleaseJson>,
}

#[derive(Deserialize)]
struct ArtistCreditJson {
    name: String,
}

#[derive(Deserialize)]
struct ReleaseJson {
    title: String,
    #[serde(default)]
    date: Option<String>,
    #[serde(default, rename = "release-group")]
    release_group: Option<ReleaseGroupJson>,
}

#[derive(Deserialize)]
struct ReleaseGroupJson {
    #[serde(default, rename = "primary-type")]
    primary_type: Option<String>,
}

#[derive(Deserialize)]
struct ArtistSearchResponse {
    #[serde(default)]
    artists: Vec<ArtistJson>,
}

#[derive(Deserialize)]
struct ArtistJson {
    id: String,
    name: String,
    #[serde(default)]
    score: u32,
    #[serde(default)]
    country: Option<String>,
    #[serde(default)]
    disambiguation: Option<String>,
    #[serde(default)]
    tags: Vec<TagJson>,
}

#[derive(Deserialize)]
struct TagJson {
    name: String,
    #[serde(default)]
    count: i32,
}

/// Lucene special characters, which would otherwise make a band name like
/// `AC/DC` or `!!!` a malformed query rather than a search term.
fn escape_lucene(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 8);
    for c in name.chars() {
        if matches!(
            c,
            '+' | '-' | '&' | '|' | '!' | '(' | ')' | '{' | '}' | '[' | ']'
                | '^' | '"' | '~' | '*' | '?' | ':' | '\\' | '/'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Best match for an artist name, or `None` if MusicBrainz knows nothing.
/// Callers must wait [`RATE_LIMIT`] between calls.
pub fn search_artist(
    client: &reqwest::blocking::Client,
    name: &str,
) -> Result<Option<ArtistMatch>> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(None);
    }
    let query = format!("artist:\"{}\"", escape_lucene(name));

    // Two transients get the same patience here, because they mean the same
    // thing: ask again in a moment.
    //
    // A 503 is MusicBrainz's rate limiter, and its own guidance is to back off
    // rather than give up. Treating it as a permanent transport failure kept
    // the bucket empty and cost whole runs — 15 names attempted, 15 lost, for
    // names as findable as Kate Bush. Measured 2026-08-17: the same request
    // that 503'd returned 200 on each of the next three tries.
    //
    // A connection that never lands is the same shape. Measured 2026-08-18:
    // 25 of 6,524 names in one pass failed with "error sending request" rather
    // than a status, on a machine also running a 14,000-station sweep. Nothing
    // was lost — unreachable names are retried next run, never recorded as
    // misses — but they polluted the one number that says whether the resolver
    // is healthy, which is the number worth keeping clean.
    let mut wait = RATE_LIMIT;
    for attempt in 0..=SERVICE_RETRIES {
        let sent = client
            .get(ARTIST_SEARCH)
            .query(&[("query", query.as_str()), ("fmt", "json"), ("limit", "1")])
            .send();

        let response = match sent {
            Ok(r) => r,
            Err(_) if attempt < SERVICE_RETRIES => {
                std::thread::sleep(wait);
                wait *= 2;
                continue;
            }
            // Out of patience: hand the real error up rather than inventing a
            // verdict. `resolve_pending` records this as unreachable, never as
            // a miss, so the name is asked again next run.
            Err(e) => return Err(e.into()),
        };

        if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE
            && attempt < SERVICE_RETRIES
        {
            std::thread::sleep(wait);
            wait *= 2;
            continue;
        }
        let parsed: ArtistSearchResponse = response.error_for_status()?.json()?;
        return Ok(best_match(&parsed));
    }
    unreachable!("the loop returns or errors on its final attempt")
}

/// The recording MusicBrainz holds for this artist and title, if any.
///
/// Same rate limit and the same patience as the artist search — this is a
/// background lookup, never a click path.
pub fn search_recording(
    client: &reqwest::blocking::Client,
    artist: &str,
    title: &str,
) -> Result<Option<RecordingMatch>> {
    let (artist, title) = (artist.trim(), title.trim());
    if artist.is_empty() || title.is_empty() {
        return Ok(None);
    }
    let query = format!(
        "artist:\"{}\" AND recording:\"{}\"",
        escape_lucene(artist),
        escape_lucene(title)
    );

    let mut wait = RATE_LIMIT;
    for attempt in 0..=SERVICE_RETRIES {
        let sent = client
            .get(RECORDING_SEARCH)
            .query(&[("query", query.as_str()), ("fmt", "json"), ("limit", "3")])
            .send();
        let response = match sent {
            Ok(r) => r,
            Err(_) if attempt < SERVICE_RETRIES => {
                std::thread::sleep(wait);
                wait *= 2;
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE
            && attempt < SERVICE_RETRIES
        {
            std::thread::sleep(wait);
            wait *= 2;
            continue;
        }
        let parsed: RecordingSearchResponse = response.error_for_status()?.json()?;
        return Ok(best_recording(&parsed));
    }
    unreachable!("the loop returns or errors on its final attempt")
}

fn best_recording(response: &RecordingSearchResponse) -> Option<RecordingMatch> {
    // Same confidence bar as an artist match: below it, a name match is a
    // guess, and a guess presented as a fact is the thing this project does
    // not do.
    let r = response
        .recordings
        .iter()
        .find(|r| r.score >= crate::artist::MIN_MATCH_SCORE as u32)?;

    // Earliest DATED release. Undated ones are not "earliest" — they are
    // unknown, and sorting them first would invent a chronology.
    let earliest = r
        .releases
        .iter()
        .filter(|rel| rel.date.as_deref().is_some_and(|d| !d.is_empty()))
        .min_by(|a, b| a.date.cmp(&b.date));

    Some(RecordingMatch {
        mbid: r.id.clone(),
        artist: r
            .artist_credit
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        title: r.title.clone(),
        length_secs: r.length.map(|ms| ms as f64 / 1000.0),
        earliest_release: earliest.map(|rel| rel.title.clone()),
        earliest_date: earliest.and_then(|rel| rel.date.clone()),
        release_type: earliest
            .and_then(|rel| rel.release_group.as_ref())
            .and_then(|g| g.primary_type.clone()),
        release_count: r.releases.len() as i64,
    })
}

fn best_match(response: &ArtistSearchResponse) -> Option<ArtistMatch> {
    let a = response.artists.first()?;
    let mut tags: Vec<(String, i32)> = a
        .tags
        .iter()
        .filter(|t| t.count > 0) // downvoted tags are not evidence
        .map(|t| (t.name.clone(), t.count))
        .collect();
    tags.sort_by(|x, y| y.1.cmp(&x.1).then_with(|| x.0.cmp(&y.0)));
    Some(ArtistMatch {
        mbid: a.id.clone(),
        name: a.name.clone(),
        score: a.score.min(100) as u8,
        country: a.country.clone(),
        disambiguation: a.disambiguation.clone(),
        tags,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tags as MusicBrainz actually returned them for Tool on 2026-08-04 —
    /// note the order: "rock" arrives before "progressive metal" despite
    /// having a seventh of the votes. Reading the array as a ranking made Tool
    /// a rock band and buried the prog-metal stations that should have
    /// matched. The count is the signal; the order is not.
    const TOOL_RESPONSE: &str = r#"{"artists":[{
      "id":"66fc5bf8-daa4-4241-b378-9bc9077939d2","name":"Tool","score":100,
      "country":"US","disambiguation":null,
      "tags":[{"name":"rock","count":6},{"name":"alternative metal","count":19},
              {"name":"progressive metal","count":40},{"name":"metal","count":5},
              {"name":"progressive rock","count":19},{"name":"disliked tag","count":0},
              {"name":"downvoted","count":-2}]}]}"#;

    #[test]
    fn tag_weight_comes_from_votes_not_array_order() {
        let parsed: SparqlFreeResponse = serde_json::from_str(TOOL_RESPONSE).unwrap();
        let m = best_match(&parsed).unwrap();
        assert_eq!(m.name, "Tool");
        assert_eq!(m.tags[0], ("progressive metal".into(), 40));
        assert_eq!(m.tags[1].1, 19);
        assert_eq!(m.tags.last().unwrap(), &("metal".to_string(), 5));
        // Zero and negative counts are not evidence of anything.
        assert!(m.tags.iter().all(|(n, _)| n != "disliked tag" && n != "downvoted"));
    }

    /// Alias so the fixture test reads clearly; the type is private.
    type SparqlFreeResponse = ArtistSearchResponse;

    /// Trimmed from the real response for Sister Nancy — "Bam Bam", which is
    /// on many releases across decades. The earliest DATED one is the answer;
    /// the undated row must not win by sorting first.
    const BAM_BAM: &str = r#"{"recordings":[{
      "id":"rec-1","title":"Bam Bam","score":100,"length":181253,
      "artist-credit":[{"name":"Sister Nancy"}],
      "releases":[
        {"title":"Throwback: Reggae Dancehall","date":"2018-06-01",
         "release-group":{"primary-type":"Album"}},
        {"title":"One Two","date":"1982","release-group":{"primary-type":"Album"}},
        {"title":"Undated Comp","release-group":{"primary-type":"Album"}}
      ]}]}"#;

    #[test]
    fn a_recording_reports_its_earliest_dated_release() {
        let parsed: RecordingSearchResponse = serde_json::from_str(BAM_BAM).unwrap();
        let m = best_recording(&parsed).unwrap();
        assert_eq!(m.artist, "Sister Nancy");
        assert_eq!(m.earliest_date.as_deref(), Some("1982"));
        assert_eq!(m.earliest_release.as_deref(), Some("One Two"));
        assert_eq!(m.release_count, 3, "all releases counted, dated or not");
        assert!((m.length_secs.unwrap() - 181.253).abs() < 1e-6);
    }

    /// A weak name match is not an answer. Presenting one as a song's facts
    /// would be exactly the estimation this project refuses.
    #[test]
    fn a_low_confidence_recording_is_no_match() {
        let weak = BAM_BAM.replace("\"score\":100", "\"score\":42");
        let parsed: RecordingSearchResponse = serde_json::from_str(&weak).unwrap();
        assert!(best_recording(&parsed).is_none());
    }

    #[test]
    fn lucene_metacharacters_are_escaped() {
        assert_eq!(escape_lucene("AC/DC"), "AC\\/DC");
        assert_eq!(escape_lucene("!!!"), "\\!\\!\\!");
        assert_eq!(escape_lucene("Sunn O)))"), "Sunn O\\)\\)\\)");
        assert_eq!(escape_lucene("Tool"), "Tool");
    }
}
