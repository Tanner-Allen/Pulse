//! Playlist files that stand between a directory entry and an actual stream.
//!
//! A measurable 6–10% of stations point at a `.pls` or `.m3u` rather than at
//! audio. Following one is a few lines; the care is in telling a playlist from
//! a stream without eating the audio, and in refusing HLS rather than
//! pretending a segment list is a stream.

/// What a URL turned out to be serving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistKind {
    /// SHOUTcast `[playlist]` INI: `File1=http://…`.
    Pls,
    /// A plain list of URLs, `#` lines ignored.
    M3u,
    /// A segmented HLS playlist. Not a stream URL — following it yields media
    /// segments, which need a different client entirely.
    Hls,
    NotAPlaylist,
}

/// Decide whether a body is worth sniffing before it is treated as audio.
///
/// Sniffing costs the first chunk of the response, so it only happens when
/// something already suggests a playlist: audio content types are trusted
/// immediately and never read.
pub fn might_be_playlist(content_type: Option<&str>, url: &str) -> bool {
    if let Some(ct) = content_type {
        let ct = ct.to_lowercase();
        // Order matters: the common playlist types are *themselves* under
        // audio/ — `audio/x-scpls` and `audio/x-mpegurl` — so checking the
        // audio prefix first would claim real playlists as streams and break
        // the whole feature.
        if ct.contains("mpegurl") || ct.contains("scpls") || ct.contains("text/") {
            return true;
        }
        if ct.starts_with("audio/") || ct.contains("ogg") || ct.contains("video/") {
            return false;
        }
    }
    let path = url.split(['?', '#']).next().unwrap_or(url).to_lowercase();
    path.ends_with(".pls") || path.ends_with(".m3u") || path.ends_with(".m3u8")
}

pub fn classify(body: &str) -> PlaylistKind {
    let head: String = body.chars().take(4096).collect::<String>().to_lowercase();
    // Any HLS-specific tag means segments, not a stream to follow.
    if head.contains("#ext-x-") {
        return PlaylistKind::Hls;
    }
    if head.contains("[playlist]") || head.contains("file1=") {
        return PlaylistKind::Pls;
    }
    if head.contains("#extm3u") || head.contains("#extinf") {
        return PlaylistKind::M3u;
    }
    // A bare list of URLs is a valid .m3u even without the header.
    if body
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(5)
        .any(|l| is_stream_url(l.trim()))
    {
        return PlaylistKind::M3u;
    }
    PlaylistKind::NotAPlaylist
}

fn is_stream_url(candidate: &str) -> bool {
    candidate.starts_with("http://") || candidate.starts_with("https://")
}

/// Stream URLs from a playlist body, in order.
///
/// Only absolute http(s) URLs are returned: a playlist is remote input, and
/// following it to a `file://` path would turn a station entry into a local
/// file read.
pub fn extract_urls(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // .pls: FileN=URL. Split once so query strings survive.
        let candidate = if let Some((key, value)) = line.split_once('=') {
            if key.trim().to_lowercase().starts_with("file") {
                value.trim()
            } else {
                continue;
            }
        } else if line.starts_with('#') || line.starts_with('[') {
            continue;
        } else {
            line
        };
        if is_stream_url(candidate) && !out.iter().any(|u| u == candidate) {
            out.push(candidate.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLS: &str = "[playlist]\r\nNumberOfEntries=2\r\n\
        File1=http://stream.example.com/live\r\nTitle1=Example FM\r\nLength1=-1\r\n\
        File2=http://backup.example.com/live\r\nVersion=2\r\n";

    const M3U: &str = "#EXTM3U\n#EXTINF:-1,Example FM\nhttp://stream.example.com/live\n";

    const HLS: &str = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:10\n\
        #EXTINF:9.9,\nsegment00001.aac\n";

    #[test]
    fn formats_are_told_apart() {
        assert_eq!(classify(PLS), PlaylistKind::Pls);
        assert_eq!(classify(M3U), PlaylistKind::M3u);
        assert_eq!(classify(HLS), PlaylistKind::Hls);
        assert_eq!(classify("\u{fffd}\u{0}binary audio bytes"), PlaylistKind::NotAPlaylist);
        assert_eq!(classify(""), PlaylistKind::NotAPlaylist);
    }

    #[test]
    fn an_hls_master_playlist_is_still_hls() {
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=128000\nhttp://x/variant.m3u8\n";
        assert_eq!(classify(master), PlaylistKind::Hls);
    }

    #[test]
    fn urls_come_out_in_order_without_duplicates() {
        assert_eq!(
            extract_urls(PLS),
            ["http://stream.example.com/live", "http://backup.example.com/live"]
        );
        assert_eq!(extract_urls(M3U), ["http://stream.example.com/live"]);
        assert_eq!(
            extract_urls("http://a/s\nhttp://a/s\nhttp://b/s"),
            ["http://a/s", "http://b/s"]
        );
    }

    #[test]
    fn query_strings_and_ports_survive() {
        let pls = "File1=http://example.com:8000/live?token=abc=123";
        assert_eq!(extract_urls(pls), ["http://example.com:8000/live?token=abc=123"]);
    }

    #[test]
    fn non_http_targets_are_never_followed() {
        let hostile = "[playlist]\nFile1=file:///C:/Windows/win.ini\n\
            File2=ftp://example.com/x\nFile3=http://ok.example.com/s\n";
        assert_eq!(extract_urls(hostile), ["http://ok.example.com/s"]);
        assert!(extract_urls("file:///etc/passwd").is_empty());
    }

    #[test]
    fn audio_responses_are_never_sniffed() {
        assert!(!might_be_playlist(Some("audio/mpeg"), "http://x/stream"));
        assert!(!might_be_playlist(Some("audio/aacp"), "http://x/stream.pls"));
        assert!(!might_be_playlist(Some("application/ogg"), "http://x/s"));
    }

    /// The real-world playlist MIME types live under `audio/`, so a naive
    /// "audio means stream" check disables playlist following entirely.
    #[test]
    fn playlist_mime_types_under_audio_are_still_playlists() {
        assert!(might_be_playlist(Some("audio/x-scpls"), "http://x/s"));
        assert!(might_be_playlist(Some("audio/x-mpegurl"), "http://x/s"));
        assert!(might_be_playlist(Some("audio/mpegurl"), "http://x/s"));
    }

    #[test]
    fn playlist_signals_are_sniffed() {
        assert!(might_be_playlist(Some("audio/x-scpls"), "http://x/s"));
        assert!(might_be_playlist(Some("application/vnd.apple.mpegurl"), "http://x/s"));
        assert!(might_be_playlist(Some("text/plain"), "http://x/s"));
        assert!(might_be_playlist(None, "http://x/listen.pls"));
        assert!(might_be_playlist(None, "http://x/listen.m3u?id=4"));
        assert!(!might_be_playlist(None, "http://x/stream"));
    }
}
