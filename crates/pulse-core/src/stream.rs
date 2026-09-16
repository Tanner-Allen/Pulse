//! Connecting to a live radio stream and reading what it is playing.
//!
//! The webview `<audio>` element cannot see ICY metadata, which is why this
//! lives in Rust: it is the only path to the app's most important signal.
//! Audio decoding is deliberately not here yet — the now-playing logger that
//! Phase 2 is built on needs the metadata and none of the sound.

use std::io::Read;
use std::time::Duration;

use reqwest::blocking::{Client, Response};

use crate::icy::{is_junk_title, split_artist_title, IcyDemuxer, IcyMetadata};
use crate::playlist;
use crate::{now_utc, Error, Result};

/// What the station says about itself in its response headers. Another
/// metadata source, and like all of them, not to be trusted alone.
#[derive(Debug, Clone, Default)]
pub struct StreamInfo {
    pub name: Option<String>,
    pub genre: Option<String>,
    pub description: Option<String>,
    pub bitrate: Option<u32>,
    pub content_type: Option<String>,
    pub metaint: usize,
}

#[derive(Debug, Clone)]
pub struct NowPlaying {
    pub raw: String,
    pub title: String,
    pub artist: Option<String>,
    pub track: Option<String>,
    pub at_utc: String,
}

/// A client for streams rather than requests.
///
/// `budget` bounds the whole connection, body included — reqwest's blocking
/// client exposes no read timeout, so this is the only guard against a server
/// that accepts the connection and then goes silent. Pass the longest you are
/// willing to listen for; `None` means block until the OS gives up, which is
/// only acceptable when something else can abandon the thread.
pub fn stream_client(budget: Option<Duration>) -> Result<Client> {
    Ok(Client::builder()
        .user_agent("Pulse/0.1 (personal music-discovery project; 94666951+Xer0z-gh@users.noreply.github.com)")
        .connect_timeout(Duration::from_secs(15))
        .timeout(budget)
        .build()?)
}

pub struct IcyStream {
    response: Response,
    demux: IcyDemuxer,
    pub info: StreamInfo,
}

/// A directory entry may point at a playlist that points at another; two hops
/// covers every real case and stops a cycle from looping forever.
const MAX_PLAYLIST_DEPTH: u8 = 2;
/// Enough to classify a playlist and read its entries without buffering audio
/// if the sniff guessed wrong.
const SNIFF_BYTES: usize = 64 * 1024;

impl IcyStream {
    pub fn connect(client: &Client, url: &str) -> Result<Self> {
        Self::connect_inner(client, url, 0)
    }

    fn connect_inner(client: &Client, url: &str, depth: u8) -> Result<Self> {
        let mut response = client
            .get(url)
            .header("Icy-MetaData", "1")
            .send()?
            .error_for_status()?;

        // Read every header up front: the body is consumed below, and a
        // closure borrowing the response would pin it.
        let header = |name: &str| -> Option<String> {
            response.headers().get(name).map(|v| {
                // ICY headers are frequently Latin-1, which is not valid
                // header text; decode leniently rather than drop the value.
                String::from_utf8_lossy(v.as_bytes()).trim().to_string()
            })
        };
        let content_type = header("content-type");
        let icy_name = header("icy-name").filter(|s| !s.is_empty());
        let icy_genre = header("icy-genre").filter(|s| !s.is_empty());
        let icy_description = header("icy-description").filter(|s| !s.is_empty());
        let icy_bitrate: Option<u32> = header("icy-br").and_then(|v| v.parse().ok());
        let metaint = header("icy-metaint")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        if content_type
            .as_deref()
            .is_some_and(|ct| ct.to_lowercase().contains("text/html"))
        {
            return Err(Error::Data(format!("{url} serves a web page, not a stream")));
        }

        // Follow a playlist to the audio behind it, but only when something
        // suggests one — sniffing an audio response would eat its first chunk.
        if playlist::might_be_playlist(content_type.as_deref(), url) {
            let mut head = Vec::with_capacity(8 * 1024);
            let mut buf = [0u8; 8 * 1024];
            while head.len() < SNIFF_BYTES {
                let n = response.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                head.extend_from_slice(&buf[..n]);
            }
            let text = String::from_utf8_lossy(&head);
            match playlist::classify(&text) {
                playlist::PlaylistKind::Hls => {
                    return Err(Error::Data(format!(
                        "{url} is an HLS playlist; segmented streams are not supported"
                    )))
                }
                playlist::PlaylistKind::Pls | playlist::PlaylistKind::M3u => {
                    if depth >= MAX_PLAYLIST_DEPTH {
                        return Err(Error::Data(format!("{url}: playlists nested too deeply")));
                    }
                    let targets = playlist::extract_urls(&text);
                    if targets.is_empty() {
                        return Err(Error::Data(format!("{url}: playlist has no stream URL")));
                    }
                    let mut last = None;
                    for target in &targets {
                        match Self::connect_inner(client, target, depth + 1) {
                            Ok(stream) => return Ok(stream),
                            Err(e) => last = Some(e),
                        }
                    }
                    return Err(last.expect("targets is non-empty"));
                }
                // The sniff was wrong and this is audio after all. The bytes
                // already read are gone, which costs a fraction of a second of
                // sound and no metadata correctness.
                playlist::PlaylistKind::NotAPlaylist => {}
            }
        }

        Ok(Self {
            demux: IcyDemuxer::new(metaint),
            info: StreamInfo {
                name: icy_name,
                genre: icy_genre,
                description: icy_description,
                bitrate: icy_bitrate,
                content_type,
                metaint,
            },
            response,
        })
    }

    /// True when the server never offered metadata, so nothing can be read
    /// from this stream but sound.
    pub fn has_metadata(&self) -> bool {
        self.info.metaint > 0
    }

    /// Read one network chunk, returning the audio with the metadata removed
    /// plus any now-playing changes. `Ok(None)` means the stream ended.
    pub fn read_chunk_bytes(&mut self, buf: &mut [u8]) -> Result<Option<(Vec<u8>, Vec<NowPlaying>)>> {
        let n = self.response.read(buf)?;
        if n == 0 {
            return Ok(None);
        }
        let mut audio = Vec::with_capacity(n);
        let events = self
            .demux
            .push(&buf[..n], &mut audio)
            .into_iter()
            .filter_map(to_now_playing)
            .collect();
        Ok(Some((audio, events)))
    }

    /// As [`Self::read_chunk_bytes`], for callers that only need to know how
    /// much audio went by.
    pub fn read_chunk(&mut self, buf: &mut [u8]) -> Result<Option<(usize, Vec<NowPlaying>)>> {
        Ok(self
            .read_chunk_bytes(buf)?
            .map(|(audio, events)| (audio.len(), events)))
    }
}

fn to_now_playing(meta: IcyMetadata) -> Option<NowPlaying> {
    let title = meta.stream_title?;
    if is_junk_title(&title) {
        return None;
    }
    let (artist, track) = split_artist_title(&title);
    Some(NowPlaying {
        raw: meta.raw,
        title,
        artist,
        track,
        at_utc: now_utc(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junk_and_empty_titles_never_become_events() {
        for raw in ["StreamTitle='';", "StreamTitle='unknown';", "StreamUrl='x';"] {
            let meta = IcyMetadata {
                raw: raw.into(),
                stream_title: crate::icy::extract_field_for_test(raw, "StreamTitle"),
                stream_url: None,
            };
            assert!(to_now_playing(meta).is_none(), "{raw:?}");
        }
    }

    #[test]
    fn a_real_title_becomes_a_split_event() {
        let meta = IcyMetadata {
            raw: "StreamTitle='Tool - Schism';".into(),
            stream_title: Some("Tool - Schism".into()),
            stream_url: None,
        };
        let np = to_now_playing(meta).unwrap();
        assert_eq!(np.artist.as_deref(), Some("Tool"));
        assert_eq!(np.track.as_deref(), Some("Schism"));
        assert!(np.at_utc.ends_with('Z'));
    }
}
