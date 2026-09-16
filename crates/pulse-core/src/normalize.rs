//! Normalization at the door: directory data arrives with tab-mangled names,
//! duplicate tag soup and empty-string non-values, and nothing downstream
//! should ever see any of that.

/// Trim and collapse internal whitespace; `None` if nothing is left.
pub fn clean_name(raw: &str) -> Option<String> {
    let s = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Comma-separated tag soup -> lowercased, deduped, order-preserving list.
pub fn clean_tags(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in raw.split(',') {
        let tag = part
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if tag.is_empty() || tag.chars().count() > 60 {
            continue;
        }
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    out
}

/// ISO 3166-1 alpha-2, uppercased; anything else is noise.
pub fn clean_country_code(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.len() == 2 && s.chars().all(|c| c.is_ascii_alphabetic()) {
        Some(s.to_ascii_uppercase())
    } else {
        None
    }
}

/// Language soup -> normalized comma list ("german, english"); `None` if empty.
pub fn clean_languages(raw: &str) -> Option<String> {
    let list = clean_tags(raw);
    if list.is_empty() {
        None
    } else {
        Some(list.join(", "))
    }
}

pub fn non_empty(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

/// Bitrate in kbps, or `None` when the directory's figure cannot be believed.
///
/// Submitters disagree about the unit: 30 stations report bits per second
/// (`128000` for a 128 kbps stream). Left alone they sort to the top of
/// anything ranked by fidelity, which is exactly what Hidden Gems does — the
/// first list it produced was almost entirely mis-scaled records.
pub fn clean_bitrate(raw: i64) -> Option<i64> {
    /// Above this nothing is plausibly kbps, so read it as bits per second.
    const BPS_THRESHOLD: i64 = 10_000;
    /// Beyond CD-rate territory the number is wrong, not impressive.
    const MAX_KBPS: i64 = 2_000;
    const MIN_KBPS: i64 = 8;

    let kbps = if raw >= BPS_THRESHOLD { raw / 1000 } else { raw };
    (MIN_KBPS..=MAX_KBPS).contains(&kbps).then_some(kbps)
}

/// Words that describe a *stream* rather than a station.
const STREAM_WORDS: &[&str] = &[
    "aac", "aacp", "aac+", "mp3", "ogg", "vorbis", "flac", "opus", "hls", "mpeg", "kbps", "kbit",
    "kb", "k", "hq", "lq", "hi", "lo", "high", "low", "quality", "stream", "bitrate",
];

/// The station behind a stream variant: `SomaFM Metal Detector (128k AAC)` and
/// `SomaFM Metal Detector (32k AAC)` share one.
///
/// These are genuinely separate rows with separate URLs, so deduplication by
/// stream URL leaves them alone and should. But a shelf of six that spends
/// four slots on one station is a shelf of three, so anything *presenting*
/// stations groups by this key.
///
/// Only trailing bracketed groups made entirely of bitrate and codec tokens
/// are stripped. `Radio ROKS Hard'n'Heavy [Rest] [UA]` keeps both of its
/// groups, because neither describes a stream — they still separate it from
/// other ROKS editions.
///
/// Punctuation and spacing are then dropped, because submitters disagree about
/// them: `Radio Narcan` and `RadioNarcan` are one station filed twice, and
/// they took two slots on the same shelf.
pub fn variant_key(name: &str) -> String {
    let mut s = name.trim();
    while let Some(stripped) = strip_stream_suffix(s) {
        s = stripped;
    }
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn strip_stream_suffix(s: &str) -> Option<&str> {
    let s = s.trim_end();
    let open = match s.chars().last()? {
        ')' => '(',
        ']' => '[',
        _ => return None,
    };
    let start = s.rfind(open)?;
    let inner = &s[start + open.len_utf8()..s.len() - 1];
    let mut tokens = inner
        .split(|c: char| !c.is_alphanumeric() && c != '+')
        .filter(|t| !t.is_empty())
        .peekable();
    tokens.peek()?;
    // Stripping everything would leave no name at all.
    let head = s[..start].trim_end();
    if head.is_empty() {
        return None;
    }
    tokens.all(is_stream_token).then_some(head)
}

fn is_stream_token(token: &str) -> bool {
    let t = token.to_ascii_lowercase();
    if t.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    if let Some(head) = t.strip_suffix('k') {
        if !head.is_empty() && head.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    STREAM_WORDS.contains(&t.as_str())
}

/// Prefer the resolved URL; a record without a usable http(s) stream is not a
/// station.
pub fn pick_stream_url(url_resolved: &str, url: &str) -> Option<String> {
    for u in [url_resolved.trim(), url.trim()] {
        if u.starts_with("http://") || u.starts_with("https://") {
            return Some(u.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_strips_tabs_and_collapses_runs() {
        assert_eq!(clean_name("\tArrow Classic Rock"), Some("Arrow Classic Rock".into()));
        assert_eq!(clean_name("A   B\t C"), Some("A B C".into()));
        assert_eq!(clean_name("  \t "), None);
        assert_eq!(clean_name(""), None);
    }

    #[test]
    fn tags_lowercase_dedupe_preserve_order() {
        assert_eq!(
            clean_tags("blasmusik,folk, marsch ,POLKA,folk,"),
            vec!["blasmusik", "folk", "marsch", "polka"]
        );
        assert_eq!(clean_tags(""), Vec::<String>::new());
        assert_eq!(clean_tags(" , ,"), Vec::<String>::new());
    }

    #[test]
    fn tags_drop_oversized_junk() {
        let junk = "x".repeat(61);
        assert_eq!(clean_tags(&format!("rock,{junk}")), vec!["rock"]);
    }

    #[test]
    fn country_code_is_strict_alpha2() {
        assert_eq!(clean_country_code("nl"), Some("NL".into()));
        assert_eq!(clean_country_code(" DE "), Some("DE".into()));
        assert_eq!(clean_country_code("Germany"), None);
        assert_eq!(clean_country_code(""), None);
    }

    #[test]
    fn bitrates_reported_in_bits_per_second_are_rescaled() {
        // Real values from the directory.
        assert_eq!(clean_bitrate(128_000), Some(128));
        assert_eq!(clean_bitrate(96_000), Some(96));
        assert_eq!(clean_bitrate(512_000), Some(512));
        // Ordinary kbps figures pass through.
        assert_eq!(clean_bitrate(128), Some(128));
        assert_eq!(clean_bitrate(320), Some(320));
        assert_eq!(clean_bitrate(1500), Some(1500), "lossless is plausible");
    }

    #[test]
    fn implausible_bitrates_become_unknown_rather_than_impressive() {
        assert_eq!(clean_bitrate(9_999), None, "not kbps, not a clean bps value");
        assert_eq!(clean_bitrate(0), None);
        assert_eq!(clean_bitrate(-5), None);
        assert_eq!(clean_bitrate(3), None, "below anything audible");
    }

    #[test]
    fn stream_variants_of_one_station_share_a_key() {
        // The four rows that filled a six-slot shelf.
        let key = variant_key("SomaFM Metal Detector (128k AAC)");
        for variant in [
            "SomaFM Metal Detector (32k AAC)",
            "SomaFM Metal Detector (128k MP3)",
            "SomaFM Metal Detector (64k AAC)",
            "SomaFM Metal Detector [320]",
            "somafm metal detector",
        ] {
            assert_eq!(variant_key(variant), key, "{variant}");
        }
    }

    #[test]
    fn a_bracket_that_is_not_a_stream_descriptor_is_part_of_the_name() {
        assert_ne!(
            variant_key("Radio ROKS Hard'n'Heavy [Rest] [UA]"),
            variant_key("Radio ROKS Hard'n'Heavy [UA]"),
            "edition markers distinguish real stations"
        );
        assert_ne!(
            variant_key("Jazz Radio (Bebop)"),
            variant_key("Jazz Radio (Swing)"),
            "genre channels are different stations, not bitrates"
        );
        // Stripping back to nothing would merge every variant-only name.
        assert_eq!(variant_key("(128k AAC)"), "128kaac");
    }

    #[test]
    fn spacing_is_not_an_identity() {
        assert_eq!(variant_key("Radio Narcan"), variant_key("RadioNarcan"));
        assert_eq!(variant_key("Jazz-FM"), variant_key("Jazz FM"));
        assert_ne!(variant_key("Radio Narcan"), variant_key("Radio Narco"));
    }

    #[test]
    fn stream_url_prefers_resolved_and_requires_http() {
        assert_eq!(
            pick_stream_url("https://a/s", "http://b/s"),
            Some("https://a/s".into())
        );
        assert_eq!(pick_stream_url("", "http://b/s"), Some("http://b/s".into()));
        assert_eq!(pick_stream_url("", "mms://old/s"), None);
        assert_eq!(pick_stream_url("", ""), None);
    }
}
