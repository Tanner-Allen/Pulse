//! Routing station tags into facets.
//!
//! Phase 1 established that a station's tag field is not a genre field: only
//! **977 of 11,769** distinct tags name a genre. The rest were left unmapped,
//! which was right — forcing `80s`, `español` and `public radio` into a genre
//! taxonomy would corrupt it — but they are not noise either. They are other
//! facets of a station, and the user filters on them.
//!
//! Facets are decided by curated rules, the same approach as the genre alias
//! list, because the alternative is guessing. A tag matching nothing is left
//! `unknown` rather than forced somewhere: an honest gap beats a wrong answer,
//! and the count of them is the measure of how much work is left.

use std::collections::HashSet;

use rusqlite::Connection;

use crate::taxonomy::normalize_genre;
use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Facet {
    /// Already resolves to the taxonomy.
    Genre,
    /// A decade or a period word.
    Era,
    /// What kind of station it is, rather than what it plays.
    Format,
    Place,
    Language,
    /// Says nothing at all: "music", "fm", "radio".
    Noise,
    Unknown,
}

impl Facet {
    pub fn as_str(self) -> &'static str {
        match self {
            Facet::Genre => "genre",
            Facet::Era => "era",
            Facet::Format => "format",
            Facet::Place => "place",
            Facet::Language => "language",
            Facet::Noise => "noise",
            Facet::Unknown => "unknown",
        }
    }
}

/// What kind of station, not what music — grouped into the categories a
/// person would actually browse. The category becomes the tag's
/// `facet_value`, so "news", "noticias" and "local news" are one shelf the
/// same way "80s", "80's" and "1980s" are one decade.
const FORMAT_GROUPS: &[(&str, &[&str])] = &[
    (
        "news",
        &[
            "news", "local news", "noticias", "news talk", "information",
            "informacion", "weather", "traffic", "traffic information",
            "traffic radio broadcast", "sports news", "full service",
        ],
    ),
    (
        "talk",
        &[
            "talk", "talk radio", "talk & speech", "radio hablada",
            "conservative talk", "political talk", "politics", "economics",
            "culture", "cultura", "features", "lifestyle", "entertainment",
            "entretenimiento", "literature", "old time radio", "podcast",
            "audiobook", "debates y deportes",
        ],
    ),
    ("sport", &["sport", "sports", "deportes", "live sports"]),
    (
        "public & community",
        &[
            "public radio", "community radio", "college radio",
            "student radio", "campus radio", "university radio", "community",
            "public service", "npr", "pri", "abc", "local radio", "local",
            "regional radio", "local music", "freeform", "multicultural",
            "international",
        ],
    ),
    ("religion", &["religious", "religion"]),
    (
        "charts & hits",
        &[
            "hits", "top 40", "top40", "top hits", "chart", "charts",
            "contemporary hits", "adult contemporary hits",
        ],
    ),
];

/// Format words that describe how a station runs rather than who it is for.
/// They classify as format so they stop being "unknown", but carry no
/// category — a browse shelf called "Commercial" would help nobody.
const FORMAT_OTHER: &[&str] = &[
    "commercial", "independent", "variety", "variada", "live dj", "automated",
];

/// Words that carry no information whatever about a station.
const NOISE: &[&str] = &[
    "music", "musica", "música", "radio", "fm", "am", "estación", "estacion",
    "online", "internet", "stream", "streaming", "web", "webradio", "live",
    "24/7", "the best", "best", "good", "new", "hot", "cool", "free",
    "misc", "miscellaneous", "exclusive", "https", "internet radio",
    "aac", "mp3", "tv",
];

/// Regions and supranational areas the country table does not carry.
const REGIONS: &[&str] = &[
    "latinoamérica", "latinoamerica", "norteamérica", "norteamerica",
    "américa", "america", "latino", "latin america", "europe", "europa",
    "asia", "africa", "áfrica", "caribe", "caribbean", "balkan", "nordic",
    "scandinavia", "middle east", "oceania",
];

/// `80s`, `80's`, `1980s`, `2000s` → the decade's first year. `80er` too:
/// German stations write decades that way, 48 of them for the eighties alone.
pub fn parse_decade(tag: &str) -> Option<i32> {
    let t = tag.trim().to_lowercase().replace('\'', "");
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    let suffix_len = if t.ends_with("er") {
        2
    } else if t.ends_with('s') {
        1
    } else {
        return None;
    };
    if digits.is_empty() || digits.len() != t.len() - suffix_len {
        return None;
    }
    match digits.len() {
        // Two digits: 30s..90s belong to the last century — a station tagged
        // "40s" plays swing, not music from 2040. Only 00s/10s/20s are read as
        // this one.
        2 => {
            let n: i32 = digits.parse().ok()?;
            if n % 10 != 0 {
                return None;
            }
            Some(if n >= 30 { 1900 + n } else { 2000 + n })
        }
        4 => {
            let n: i32 = digits.parse().ok()?;
            // Nothing later than the current decade: a 2040s tag is a typo or
            // a joke, and either way not a decade of recorded music.
            if n % 10 != 0 || !(1900..=2020).contains(&n) {
                return None;
            }
            Some(n)
        }
        _ => None,
    }
}

/// Period words with no specific decade.
fn is_period_word(tag: &str) -> bool {
    matches!(
        tag,
        "oldies"
            | "retro"
            | "ретро"
            | "classic hits"
            | "classics"
            | "nostalgia"
            | "vintage"
            | "golden oldies"
            | "goldies"
            | "decades"
    )
}

#[derive(Debug, Default, Clone, Copy)]
pub struct FacetStats {
    pub genre: i64,
    pub era: i64,
    pub format: i64,
    pub place: i64,
    pub language: i64,
    pub noise: i64,
    pub unknown: i64,
}

impl FacetStats {
    pub fn total(&self) -> i64 {
        self.genre + self.era + self.format + self.place + self.language + self.noise + self.unknown
    }

    fn count(&mut self, facet: Facet) {
        let slot = match facet {
            Facet::Genre => &mut self.genre,
            Facet::Era => &mut self.era,
            Facet::Format => &mut self.format,
            Facet::Place => &mut self.place,
            Facet::Language => &mut self.language,
            Facet::Noise => &mut self.noise,
            Facet::Unknown => &mut self.unknown,
        };
        *slot += 1;
    }
}

/// Assign a facet to every tag. Idempotent; safe to re-run after an ingest.
pub fn classify_tags(conn: &mut Connection) -> Result<FacetStats> {
    // Places and languages come from the library's own columns rather than a
    // hand-written list: the directory already tells us which country and
    // language names occur, and they are spelt the way its submitters spell
    // them.
    let places: HashSet<String> = {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT LOWER(country) FROM stations WHERE country IS NOT NULL \
             UNION SELECT DISTINCT LOWER(country_code) FROM stations WHERE country_code IS NOT NULL \
             UNION SELECT DISTINCT LOWER(state) FROM stations WHERE state IS NOT NULL",
        )?;
        let mut set = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<HashSet<String>, _>>()?;
        set.extend(REGIONS.iter().map(|s| s.to_string()));
        set
    };
    let languages: HashSet<String> = {
        let mut stmt = conn.prepare("SELECT DISTINCT languages FROM stations WHERE languages IS NOT NULL")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?;
        // The column holds comma lists; each part is a language name.
        rows.iter()
            .flat_map(|s| s.split(',').map(|p| p.trim().to_string()))
            // The column is submitter-filled and holds things that are not
            // languages: "greek music" put 112 stations' tag into the
            // language facet, "discography" 82. A language name does not
            // contain these words.
            .filter(|s| {
                !s.is_empty()
                    && !s.contains("music")
                    && !s.contains("discography")
                    && !s.contains("radio")
            })
            .collect()
    };

    let genres: HashSet<String> = {
        let mut stmt = conn.prepare("SELECT name FROM genres")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<HashSet<String>, _>>()?;
        rows
    };
    let aliases: HashSet<String> = {
        let mut stmt = conn.prepare("SELECT alias FROM genre_aliases")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<std::result::Result<HashSet<String>, _>>()?;
        rows
    };

    let tags: Vec<(i64, String)> = {
        let mut stmt = conn.prepare("SELECT id, name FROM tags")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<Vec<(i64, String)>, _>>()?;
        rows
    };

    let mut stats = FacetStats::default();
    let tx = conn.transaction()?;
    {
        let mut update = tx.prepare("UPDATE tags SET facet = ?2, facet_value = ?3 WHERE id = ?1")?;
        for (id, name) in &tags {
            let key = normalize_genre(name).unwrap_or_else(|| name.to_lowercase());
            let (facet, value) = classify_one(&key, &genres, &aliases, &places, &languages);
            stats.count(facet);
            update.execute(rusqlite::params![id, facet.as_str(), value])?;
        }
    }
    tx.commit()?;
    Ok(stats)
}

fn classify_one(
    key: &str,
    genres: &HashSet<String>,
    aliases: &HashSet<String>,
    places: &HashSet<String>,
    languages: &HashSet<String>,
) -> (Facet, Option<String>) {
    // Genre wins: it is the only facet with a curated vocabulary behind it,
    // and a tag that resolves there is already doing useful work.
    if genres.contains(key) || aliases.contains(key) {
        return (Facet::Genre, None);
    }
    if let Some(decade) = parse_decade(key) {
        return (Facet::Era, Some(decade.to_string()));
    }
    if is_period_word(key) {
        return (Facet::Era, None);
    }
    for (category, words) in FORMAT_GROUPS {
        if words.contains(&key) {
            return (Facet::Format, Some((*category).to_string()));
        }
    }
    if FORMAT_OTHER.contains(&key) {
        return (Facet::Format, None);
    }
    // Noise outranks places and languages: those sets are built from the
    // directory's own country/state/language columns, and submitters put
    // junk there — a station with state "Music" made 1,783 stations' most
    // common tag a *place*, and "AAC" and "TV" landed the same way.
    if NOISE.contains(&key) {
        return (Facet::Noise, None);
    }
    if languages.contains(key) {
        return (Facet::Language, Some(key.to_string()));
    }
    if places.contains(key) {
        return (Facet::Place, Some(key.to_string()));
    }
    (Facet::Unknown, None)
}

/// How many stations each facet actually reaches.
///
/// Tag counts flatter: the format list is forty words but they sit on
/// thousands of stations, while thousands of unknown tags appear once each.
/// Coverage is what decides whether a facet can become a filter.
pub fn coverage(conn: &Connection) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT t.facet, COUNT(DISTINCT st.station_id) n \
         FROM tags t JOIN station_tags st ON st.tag_id = t.id \
         JOIN stations s ON s.id = st.station_id AND s.canonical_id IS NULL \
         WHERE t.facet IS NOT NULL \
         GROUP BY t.facet ORDER BY n DESC",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<Vec<(String, i64)>, _>>()?;
    Ok(rows)
}

/// Decades the library actually carries, with how many stations claim each.
pub fn decades(conn: &Connection) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT t.facet_value, COUNT(DISTINCT st.station_id) n \
         FROM tags t JOIN station_tags st ON st.tag_id = t.id \
         JOIN stations s ON s.id = st.station_id AND s.canonical_id IS NULL \
         WHERE t.facet = 'era' AND t.facet_value IS NOT NULL \
         GROUP BY t.facet_value ORDER BY t.facet_value DESC",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<Vec<(String, i64)>, _>>()?;
    Ok(rows)
}

/// Format categories the library carries — news, talk, sport and their
/// peers — with how many stations each reaches. The category order follows
/// FORMAT_GROUPS, which is written biggest-audience first.
pub fn formats(conn: &Connection) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT t.facet_value, COUNT(DISTINCT st.station_id) n \
         FROM tags t JOIN station_tags st ON st.tag_id = t.id \
         JOIN stations s ON s.id = st.station_id AND s.canonical_id IS NULL \
         WHERE t.facet = 'format' AND t.facet_value IS NOT NULL \
         GROUP BY t.facet_value",
    )?;
    let mut rows: Vec<(String, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    let rank = |name: &str| {
        FORMAT_GROUPS
            .iter()
            .position(|(c, _)| *c == name)
            .unwrap_or(usize::MAX)
    };
    rows.sort_by_key(|(name, _)| rank(name));
    Ok(rows)
}

/// Stations tagged with a given decade, best first.
pub fn stations_in_decade(conn: &Connection, decade: &str, limit: usize) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT s.id FROM stations s \
         JOIN station_tags st ON st.station_id = s.id \
         JOIN tags t ON t.id = st.tag_id \
         WHERE t.facet = 'era' AND t.facet_value = ?1 AND s.canonical_id IS NULL \
         ORDER BY s.votes DESC LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![decade, limit as i64], |r| r.get(0))?
        .collect::<std::result::Result<Vec<i64>, _>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decades_parse_the_way_stations_write_them() {
        assert_eq!(parse_decade("80s"), Some(1980));
        assert_eq!(parse_decade("80's"), Some(1980));
        assert_eq!(parse_decade("1980s"), Some(1980));
        assert_eq!(parse_decade("90s"), Some(1990));
        assert_eq!(parse_decade("70s"), Some(1970));
        assert_eq!(parse_decade("50s"), Some(1950));
        assert_eq!(parse_decade("00s"), Some(2000));
        assert_eq!(parse_decade("2000s"), Some(2000));
        assert_eq!(parse_decade("2010s"), Some(2010));
        assert_eq!(parse_decade("20s"), Some(2020));

        // A station tagged "40s" plays swing. Reading it as 2040 put three
        // impossible decades into the library on the first run.
        assert_eq!(parse_decade("40s"), Some(1940));
        assert_eq!(parse_decade("30s"), Some(1930));
        assert_eq!(parse_decade("1940s"), Some(1940));

        // German stations write decades with "er".
        assert_eq!(parse_decade("80er"), Some(1980));
        assert_eq!(parse_decade("1980er"), Some(1980));
        assert_eq!(parse_decade("power"), None, "'er' alone is not a decade");
    }

    #[test]
    fn junk_in_the_place_columns_cannot_steal_a_noise_word() {
        // Real failure: a station with state "Music" put "music" into the
        // place set, and 1,783 stations' most common tag became a *place*.
        let (g, a, mut p, l) = sets();
        p.insert("music".to_string());
        p.insert("tv".to_string());
        let of = |k: &str| classify_one(k, &g, &a, &p, &l).0;
        assert_eq!(of("music"), Facet::Noise);
        assert_eq!(of("tv"), Facet::Noise);
        assert_eq!(of("mexico"), Facet::Place, "real places still route");
    }

    #[test]
    fn decades_that_have_not_happened_are_refused() {
        assert_eq!(parse_decade("2040s"), None);
        assert_eq!(parse_decade("2030s"), None);
        assert_eq!(parse_decade("2100s"), None);
    }

    #[test]
    fn things_that_merely_look_like_decades_are_refused() {
        assert_eq!(parse_decade("classics"), None);
        assert_eq!(parse_decade("hits"), None);
        assert_eq!(parse_decade("85s"), None, "not a decade boundary");
        assert_eq!(parse_decade("123s"), None);
        assert_eq!(parse_decade("1985s"), None);
        assert_eq!(parse_decade("80"), None, "no trailing s");
        assert_eq!(parse_decade("s"), None);
        assert_eq!(parse_decade("1800s"), None, "before recorded radio");
    }

    fn sets() -> (HashSet<String>, HashSet<String>, HashSet<String>, HashSet<String>) {
        (
            HashSet::from(["jazz".to_string(), "rock".to_string()]),
            HashSet::from(["dnb".to_string()]),
            HashSet::from(["mexico".to_string(), "méxico".to_string(), "us".to_string()]),
            HashSet::from(["spanish".to_string(), "greek".to_string()]),
        )
    }

    #[test]
    fn each_kind_of_tag_finds_its_facet() {
        let (g, a, p, l) = sets();
        let of = |k: &str| classify_one(k, &g, &a, &p, &l).0;
        assert_eq!(of("jazz"), Facet::Genre);
        assert_eq!(of("dnb"), Facet::Genre, "an alias is still a genre");
        assert_eq!(of("80s"), Facet::Era);
        assert_eq!(of("oldies"), Facet::Era);
        assert_eq!(of("public radio"), Facet::Format);
        assert_eq!(of("noticias"), Facet::Format);
        assert_eq!(of("greek"), Facet::Language);
        assert_eq!(of("méxico"), Facet::Place);
        assert_eq!(of("music"), Facet::Noise);
        assert_eq!(of("fm"), Facet::Noise);
    }

    #[test]
    fn format_tags_fold_into_the_shelf_a_person_would_browse() {
        let (g, a, p, l) = sets();
        let of = |k: &str| classify_one(k, &g, &a, &p, &l);
        // "news", "noticias" and "local news" are one shelf, the same way
        // every spelling of the eighties is one decade.
        for tag in ["news", "noticias", "local news", "weather"] {
            assert_eq!(of(tag), (Facet::Format, Some("news".into())), "{tag}");
        }
        assert_eq!(of("npr"), (Facet::Format, Some("public & community".into())));
        assert_eq!(of("deportes"), (Facet::Format, Some("sport".into())));
        // How a station runs is format, but not a shelf.
        assert_eq!(of("commercial"), (Facet::Format, None));
    }

    #[test]
    fn an_unrecognised_tag_is_left_unknown_rather_than_forced() {
        let (g, a, p, l) = sets();
        assert_eq!(classify_one("moi merino", &g, &a, &p, &l).0, Facet::Unknown);
        assert_eq!(classify_one("zzz qqq", &g, &a, &p, &l).0, Facet::Unknown);
    }

    #[test]
    fn genre_beats_every_other_reading() {
        // "rock" is a place in some gazetteers and a genre here; the taxonomy
        // has to win or the library loses stations to the place facet.
        let (g, a, mut p, l) = sets();
        p.insert("rock".to_string());
        assert_eq!(classify_one("rock", &g, &a, &p, &l).0, Facet::Genre);
    }

    #[test]
    fn a_decade_carries_its_value_so_it_can_be_filtered_on() {
        let (g, a, p, l) = sets();
        assert_eq!(
            classify_one("80's", &g, &a, &p, &l),
            (Facet::Era, Some("1980".to_string()))
        );
        assert_eq!(classify_one("oldies", &g, &a, &p, &l).1, None);
    }
}
