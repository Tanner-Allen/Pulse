//! ICY (SHOUTcast/Icecast) metadata demultiplexing.
//!
//! A stream that answers `Icy-MetaData: 1` interleaves metadata into the audio
//! bytes: every `icy-metaint` bytes of audio comes one length byte, and if it
//! is non-zero, `len * 16` bytes of text padded with NULs. Get the counting
//! wrong by one byte and the audio decodes to noise, so this is a state
//! machine that survives arbitrary chunk boundaries and is tested against them.
//!
//! This is the app's single most important data source — it is the only way to
//! know what a station is playing right now — which is why it lives in a pure,
//! exhaustively testable module with no I/O in it.

/// `StreamTitle='Artist - Title';StreamUrl='...';`
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IcyMetadata {
    pub raw: String,
    pub stream_title: Option<String>,
    pub stream_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Audio,
    /// Expecting the single length byte.
    Length,
    /// Reading `remaining` more metadata bytes.
    Metadata { remaining: usize },
}

#[derive(Debug)]
pub struct IcyDemuxer {
    metaint: usize,
    until_meta: usize,
    state: State,
    buf: Vec<u8>,
}

impl IcyDemuxer {
    /// `metaint` of 0 means the server sent no `icy-metaint`, so the stream is
    /// pure audio and every byte passes through untouched.
    pub fn new(metaint: usize) -> Self {
        Self {
            metaint,
            until_meta: metaint,
            state: State::Audio,
            buf: Vec::new(),
        }
    }

    pub fn metaint(&self) -> usize {
        self.metaint
    }

    /// Split one chunk into audio (appended to `audio`) and any complete
    /// metadata blocks it contained.
    pub fn push(&mut self, mut input: &[u8], audio: &mut Vec<u8>) -> Vec<IcyMetadata> {
        let mut found = Vec::new();
        if self.metaint == 0 {
            audio.extend_from_slice(input);
            return found;
        }
        while !input.is_empty() {
            match self.state {
                State::Audio => {
                    let take = self.until_meta.min(input.len());
                    audio.extend_from_slice(&input[..take]);
                    input = &input[take..];
                    self.until_meta -= take;
                    if self.until_meta == 0 {
                        self.state = State::Length;
                    }
                }
                State::Length => {
                    let len = input[0] as usize * 16;
                    input = &input[1..];
                    if len == 0 {
                        // The common case: nothing changed since last block.
                        self.until_meta = self.metaint;
                        self.state = State::Audio;
                    } else {
                        self.buf.clear();
                        self.state = State::Metadata { remaining: len };
                    }
                }
                State::Metadata { remaining } => {
                    let take = remaining.min(input.len());
                    self.buf.extend_from_slice(&input[..take]);
                    input = &input[take..];
                    let left = remaining - take;
                    if left == 0 {
                        found.push(parse_metadata(&self.buf));
                        self.buf.clear();
                        self.until_meta = self.metaint;
                        self.state = State::Audio;
                    } else {
                        self.state = State::Metadata { remaining: left };
                    }
                }
            }
        }
        found
    }
}

fn parse_metadata(bytes: &[u8]) -> IcyMetadata {
    // Stations send UTF-8, Latin-1 and outright mojibake; lossy decoding keeps
    // a bad encoding from killing the stream.
    let raw = String::from_utf8_lossy(bytes)
        .trim_end_matches('\0')
        .trim()
        .to_string();
    IcyMetadata {
        stream_title: extract_field(&raw, "StreamTitle").and_then(|t| clean_stream_title(&t)),
        stream_url: extract_field(&raw, "StreamUrl"),
        raw,
    }
}

/// Strip an automation system's track number off the front of a title.
///
/// Real cases from a live sample: `36.DAI - Znowu Piszesz Do Mnie W Nocy` and
/// `14. 2 Crónicas`. Left alone, the number fuses to the artist and every
/// downstream lookup misses. The tradeoff is accepted knowingly: a title that
/// genuinely begins `"3. "` loses it. Bounded to three digits so years and
/// catalogue numbers survive.
pub fn clean_stream_title(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    let bytes = s.as_bytes();
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if (1..=3).contains(&digits) && matches!(bytes.get(digits), Some(b'.') | Some(b')')) {
        let rest = s[digits + 1..].trim_start();
        // Only when something substantial is left, so "1." alone stays as-is.
        if rest.chars().count() >= 3 {
            s = rest;
        }
    }
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Pull `Field='value'` out of the block. Values may contain `;` and `=`, so
/// the terminator is the closing quote, not the separator.
fn extract_field(raw: &str, field: &str) -> Option<String> {
    let key = format!("{field}=");
    let start = raw.find(&key)? + key.len();
    let rest = &raw[start..];
    let value = match rest.strip_prefix('\'') {
        Some(quoted) => quoted.split('\'').next().unwrap_or(""),
        // Unquoted values do exist in the wild; fall back to the separator.
        None => rest.split(';').next().unwrap_or("").trim(),
    };
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

#[cfg(test)]
pub(crate) fn extract_field_for_test(raw: &str, field: &str) -> Option<String> {
    extract_field(raw, field)
}

/// Split a stream title into artist and track. Convention is `Artist - Title`;
/// splitting on the *first* separator keeps titles that contain one intact.
pub fn split_artist_title(title: &str) -> (Option<String>, Option<String>) {
    let title = title.trim();
    if title.is_empty() {
        return (None, None);
    }
    // Some automation announces "TRACK by ARTIST - SHOW on station.com", which
    // the usual rule reads backwards: artist "Comatose by Skillet", track
    // "walmradio.com". Only applied when the right-hand side is plainly
    // station or show furniture, because bands really are called things like
    // "Death by Stereo" and "Death by Stereo - Sing" must stay intact.
    if let Some((left, right)) = title.split_once(" - ") {
        if is_station_furniture(right) {
            if let Some((track, artist)) = left.rsplit_once(" by ") {
                let (artist, track) = (artist.trim(), track.trim());
                if !artist.is_empty() && !track.is_empty() {
                    return (Some(artist.to_string()), Some(track.to_string()));
                }
            }
        }
    }

    match title.split_once(" - ") {
        Some((artist, track)) => {
            let artist = artist.trim();
            let mut track = track.trim();
            if artist.is_empty() || track.is_empty() {
                return (None, Some(title.to_string()));
            }
            // Automation that stamps the artist twice: seen live as
            // "Bon Jovi - Bon Jovi - Blood On Blood".
            if let Some(rest) = track.strip_prefix(artist) {
                if let Some(rest) = rest.trim_start().strip_prefix('-') {
                    let rest = rest.trim();
                    if !rest.is_empty() {
                        track = rest;
                    }
                }
            }
            (Some(artist.to_string()), Some(track.to_string()))
        }
        None => (None, Some(title.to_string())),
    }
}

/// Does this half of a title look like the station talking, rather than music?
fn is_station_furniture(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains(".com")
        || t.contains(".net")
        || t.contains(".org")
        || t.contains(".fm")
        || t.contains("http")
        || t.contains(" on ")
}

/// Titles that carry no song: station idents, ad breaks, empty placeholders.
/// Logging these as songs would poison the observed-play profile that the
/// whole recommendation design rests on.
pub fn is_junk_title(title: &str) -> bool {
    let t = title.trim().to_lowercase();
    if t.is_empty() || t.len() < 2 {
        return true;
    }
    const JUNK: &[&str] = &[
        "unknown",
        "unknown - unknown",
        "unknown artist",
        "no title",
        "notitle",
        "n/a",
        "null",
        "-",
        "advert",
        "advertisement",
        "commercial",
        "jingle",
        "station id",
        "live stream",
        "listen live",
    ];
    // A URL anywhere means the station is advertising itself, not naming a
    // song — seen live as "Tracklist: https://dancewave.online".
    if JUNK.contains(&t.as_str()) || t.contains("http://") || t.contains("https://") {
        return true;
    }
    // Placeholder templates a station never filled in, e.g.
    // `artist - < Radio palakkad >` seen live.
    if t.starts_with("artist -") || t.starts_with("artist-") {
        return true;
    }
    // Nothing to read: "@@", "---", a lone replacement character. Length
    // alone does not catch these, and they arrive as an "artist" otherwise.
    if !t.chars().any(char::is_alphanumeric) {
        return true;
    }
    // Ad-scheduler markers and the break text itself, seen live as
    // `ADWTAG_60000 - Big R Radio - We'll Be Right Back After This Message`
    // and `THIS STATION WILL CONTINUE AFTER THIS BREAK`.
    // "right back" on its own is not enough — *Right Back At You* is a real
    // song, and the ad marker is already caught by its own tag.
    if t.contains("adwtag") || t.contains("after this break") {
        return true;
    }
    // An automation system leaking its own API response into the metadata
    // field: `{"status":1,"message":"Ok","result":"Ok","errorCode":0}`.
    if t.starts_with('{') && t.contains("\":") {
        return true;
    }
    t.contains('<') && t.contains('>')
}

/// True when the "artist" is really the station talking about itself —
/// `RADIO BOB - Alternative Rock`, `Big FM - ...`. Logging these as artists
/// poisons the observed-play profile with the station's own name.
///
/// `station_name` is the station as the directory knows it; comparison is
/// loose because the two rarely match exactly.
pub fn artist_is_station_ident(artist: &str, station_name: &str) -> bool {
    /// Words that say "this is a radio station", not "this is who I am".
    const BROADCAST: &[&str] = &[
        "radio", "fm", "am", "the", "online", "web", "live", "stream", "hits", "music", "net",
    ];
    fn tokens(s: &str) -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty() && !BROADCAST.contains(t))
            .map(str::to_string)
            .collect()
    }

    let lower = artist.trim().to_lowercase();
    let artist_tokens = tokens(artist);
    if artist_tokens.is_empty() {
        // Nothing but broadcast words: "FM", "Radio", "Web Radio".
        return !lower.is_empty();
    }
    let station_tokens = tokens(station_name);

    // Every distinctive word of the "artist" also names the station. Prefix
    // matching is allowed but kept tight — "bob" matches "bobs", and must not
    // match "bobsleigh", or the band Air would vanish into "Airwaves Radio".
    artist_tokens.iter().all(|a| {
        station_tokens.iter().any(|s| {
            s == a || (a.len() >= 3 && s.len() <= a.len() + 2 && s.starts_with(a.as_str()))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a stream: `metaint` audio bytes, then a metadata block, repeated.
    fn stream(metaint: usize, audio_byte: u8, blocks: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        for block in blocks {
            out.extend(std::iter::repeat_n(audio_byte, metaint));
            if block.is_empty() {
                out.push(0);
            } else {
                let mut b = block.as_bytes().to_vec();
                while !b.len().is_multiple_of(16) {
                    b.push(0);
                }
                out.push((b.len() / 16) as u8);
                out.extend_from_slice(&b);
            }
        }
        out
    }

    #[test]
    fn extracts_title_and_keeps_audio_exact() {
        let data = stream(64, 0xAA, &["StreamTitle='Boards of Canada - Roygbiv';"]);
        let mut demux = IcyDemuxer::new(64);
        let mut audio = Vec::new();
        let meta = demux.push(&data, &mut audio);
        assert_eq!(audio.len(), 64);
        assert!(audio.iter().all(|&b| b == 0xAA), "no metadata leaked into audio");
        assert_eq!(meta.len(), 1);
        assert_eq!(
            meta[0].stream_title.as_deref(),
            Some("Boards of Canada - Roygbiv")
        );
    }

    #[test]
    fn survives_every_possible_chunk_boundary() {
        let data = stream(
            32,
            0x11,
            &["StreamTitle='A - B';", "", "StreamTitle='C - D';"],
        );
        // A one-byte-at-a-time feed exercises every split point at once.
        for chunk_size in [1, 2, 3, 7, 16, 17, 33, 64] {
            let mut demux = IcyDemuxer::new(32);
            let mut audio = Vec::new();
            let mut titles = Vec::new();
            for chunk in data.chunks(chunk_size) {
                for m in demux.push(chunk, &mut audio) {
                    titles.push(m.stream_title.clone().unwrap_or_default());
                }
            }
            assert_eq!(audio.len(), 96, "chunk size {chunk_size}");
            assert!(audio.iter().all(|&b| b == 0x11), "chunk size {chunk_size}");
            assert_eq!(titles, ["A - B", "C - D"], "chunk size {chunk_size}");
        }
    }

    #[test]
    fn zero_length_blocks_are_not_metadata() {
        let data = stream(16, 0x22, &["", "", ""]);
        let mut demux = IcyDemuxer::new(16);
        let mut audio = Vec::new();
        assert!(demux.push(&data, &mut audio).is_empty());
        assert_eq!(audio.len(), 48);
    }

    #[test]
    fn metaint_zero_passes_everything_through() {
        let mut demux = IcyDemuxer::new(0);
        let mut audio = Vec::new();
        let meta = demux.push(&[1, 2, 3, 4, 5], &mut audio);
        assert!(meta.is_empty());
        assert_eq!(audio, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn invalid_utf8_does_not_kill_the_stream() {
        let mut block = b"StreamTitle='Bj\xF6rk - J\xF3ga';".to_vec(); // Latin-1
        while !block.len().is_multiple_of(16) {
            block.push(0);
        }
        let mut data = vec![0x33; 16];
        data.push((block.len() / 16) as u8);
        data.extend_from_slice(&block);

        let mut demux = IcyDemuxer::new(16);
        let mut audio = Vec::new();
        let meta = demux.push(&data, &mut audio);
        assert_eq!(meta.len(), 1);
        let title = meta[0].stream_title.as_deref().unwrap();
        assert!(title.starts_with("Bj"), "got {title:?}");
        assert!(title.contains(" - "));
    }

    #[test]
    fn fields_survive_semicolons_and_equals_in_values() {
        let raw = "StreamTitle='AC/DC - T.N.T; Live=1';StreamUrl='http://x.example/?a=b';";
        assert_eq!(
            extract_field(raw, "StreamTitle").as_deref(),
            Some("AC/DC - T.N.T; Live=1")
        );
        assert_eq!(
            extract_field(raw, "StreamUrl").as_deref(),
            Some("http://x.example/?a=b")
        );
        assert_eq!(extract_field(raw, "Missing"), None);
        assert_eq!(extract_field("StreamTitle='';", "StreamTitle"), None);
    }

    #[test]
    fn artist_title_splits_on_the_first_separator() {
        assert_eq!(
            split_artist_title("Tool - Schism"),
            (Some("Tool".into()), Some("Schism".into()))
        );
        assert_eq!(
            split_artist_title("Godspeed You! Black Emperor - Storm - Part 1"),
            (
                Some("Godspeed You! Black Emperor".into()),
                Some("Storm - Part 1".into())
            )
        );
        // No separator: it is a title, not an artist.
        assert_eq!(
            split_artist_title("Morning Show"),
            (None, Some("Morning Show".into()))
        );
        assert_eq!(split_artist_title("  "), (None, None));
        assert_eq!(
            split_artist_title(" - Orphan"),
            (None, Some("- Orphan".into()))
        );
    }

    /// Every string here was announced by a real station during a probe run on
    /// 2026-08-04 and defeated the pipeline. They are the regression corpus.
    #[test]
    fn real_titles_that_broke_the_pipeline() {
        // Automation track numbers fused to the artist.
        assert_eq!(
            clean_stream_title("36.DAI - Znowu Piszesz Do Mnie W Nocy").as_deref(),
            Some("DAI - Znowu Piszesz Do Mnie W Nocy")
        );
        assert_eq!(
            clean_stream_title("14. 2 Crónicas").as_deref(),
            Some("2 Crónicas")
        );
        assert_eq!(
            clean_stream_title("251. 051. Ayyubiy").as_deref(),
            Some("051. Ayyubiy")
        );
        // Not a track number: keep four-digit and bare numbers intact.
        assert_eq!(
            clean_stream_title("1979. Something").as_deref(),
            Some("1979. Something")
        );
        assert_eq!(clean_stream_title("99 Luftballons").as_deref(), Some("99 Luftballons"));
        assert_eq!(clean_stream_title("1.").as_deref(), Some("1."));

        // An unfilled template.
        assert!(is_junk_title("artist - < Radio palakkad >"));

        // Automation stamping the artist twice.
        assert_eq!(
            split_artist_title("Bon Jovi - Bon Jovi - Blood On Blood (Disc 1)"),
            (Some("Bon Jovi".into()), Some("Blood On Blood (Disc 1)".into()))
        );
        // A track that legitimately opens with the artist's name is untouched.
        assert_eq!(
            split_artist_title("Bad Company - Bad Company"),
            (Some("Bad Company".into()), Some("Bad Company".into()))
        );

        // "TRACK by ARTIST - show on station", seen live across a whole
        // network of stations; the naive rule reads it backwards.
        assert_eq!(
            split_artist_title("Comatose by Skillet - walmradio.com"),
            (Some("Skillet".into()), Some("Comatose".into()))
        );
        assert_eq!(
            split_artist_title(
                "Lonesome Lover Blues by Pete Candoli - Classic Vinyl on walmradio.com"
            ),
            (Some("Pete Candoli".into()), Some("Lonesome Lover Blues".into()))
        );
        // ...but a band whose name contains "by" must survive intact.
        assert_eq!(
            split_artist_title("Death by Stereo - Sing"),
            (Some("Death by Stereo".into()), Some("Sing".into()))
        );
        assert_eq!(
            split_artist_title("Death From Above 1979 - Romantic Rights"),
            (
                Some("Death From Above 1979".into()),
                Some("Romantic Rights".into())
            )
        );

        // A station advertising its own tracklist is not a song.
        assert!(is_junk_title("Tracklist: https://dancewave.online"));

        // The station announcing itself as the artist.
        assert!(artist_is_station_ident("RADIO BOB", "BOBs Alternative Rock"));
        assert!(artist_is_station_ident("Big FM", "Big FM"));
        assert!(artist_is_station_ident("FM", "Mekke Fm"));
        // A real artist must survive, even sharing a word with the station.
        assert!(!artist_is_station_ident("Dee Dee Bridgewater", "Jazz Ethopia World"));
        assert!(!artist_is_station_ident("Fred Simon", "Linn Jazz"));
        // A one-word band must not be swallowed by a loose prefix match.
        assert!(!artist_is_station_ident("Air", "Airwaves Jazz Radio"));
        assert!(!artist_is_station_ident("Tool", "Toolbox Sessions"));
        // ...but the station's own short name still counts as an ident.
        assert!(artist_is_station_ident("Nova", "Nova Radio"));
    }

    #[test]
    fn junk_titles_are_recognised() {
        for t in ["", " ", "unknown", "UNKNOWN - UNKNOWN", "n/a", "-", "advert"] {
            assert!(is_junk_title(t), "{t:?} should be junk");
        }
        for t in ["Tool - Schism", "Radiohead - Idioteque"] {
            assert!(!is_junk_title(t), "{t:?} should not be junk");
        }
        assert!(is_junk_title("http://example.com/stream"));

        // Both from the first real sweep of the verified library.
        assert!(
            is_junk_title("ADWTAG_60000 - Big R Radio - We'll Be Right Back After This Message"),
            "an ad-scheduler marker is not a song"
        );
        for t in ["@@", "---", "\u{fffd}\u{fffd} \u{fffd}"] {
            assert!(is_junk_title(t), "{t:?} has nothing to read");
        }
        // A title that is mostly symbols but names something still counts.
        assert!(!is_junk_title("!!! - Me and Giuliani"));

        // From the 12,000-station sweep: an automation system leaking its own
        // API response, and the ad break announcing itself.
        assert!(is_junk_title(
            "{\"status\":1,\"message\":\"Ok\",\"result\":\"Ok\",\"errorCode\":0} 0"
        ));
        assert!(is_junk_title("THIS STATION WILL CONTINUE AFTER THIS BREAK"));
        // A song whose title merely mentions coming back is still a song.
        assert!(!is_junk_title("Eminem - Right Back At You"));
    }
}
