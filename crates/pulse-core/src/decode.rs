//! Decoding a live stream with symphonia driven directly.
//!
//! Going through a file-oriented decoder does not work for radio. Handed a
//! source that implements `Seek`, such a decoder assumes it can rewind freely
//! and, when its first format guess fails, falls back to trying every other
//! format — a search that never terminates against a stream with no end. That
//! cost AAC and AAC+ entirely, which is 28% of stations.
//!
//! The fix is to stop lying about the source. [`LiveMediaSource`] tells
//! symphonia plainly that the stream is **not seekable and has no length**, so
//! probing stays bounded and the right reader is chosen once.

use std::time::Duration;

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::default::formats::{AdtsReader, MpaReader};

use crate::player::{Codec, LiveSource};
use crate::{Error, Result};

/// A live stream presented to symphonia honestly.
pub struct LiveMediaSource(pub LiveSource);

impl std::io::Read for LiveMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl std::io::Seek for LiveMediaSource {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.0.seek(pos)
    }
}

impl MediaSource for LiveMediaSource {
    /// False, and this single answer is the whole fix: it stops symphonia
    /// from trying to rewind a broadcast.
    fn is_seekable(&self) -> bool {
        false
    }

    /// A stream that has not finished has no length.
    fn byte_len(&self) -> Option<u64> {
        None
    }
}

/// One decoded packet: interleaved samples plus the format they are in.
pub struct DecodedPacket {
    pub samples: Vec<f32>,
    pub channels: u16,
    pub sample_rate: u32,
}

/// A decoder bound to a live stream, yielding packets until it ends.
pub struct LiveDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
}

impl LiveDecoder {
    pub fn open(source: LiveSource, codec: Codec) -> Result<Self> {
        let mss = MediaSourceStream::new(Box::new(LiveMediaSource(source)), Default::default());

        // The reader is chosen from the stream's declared content type rather
        // than discovered by probing. Probing a source with no end means
        // reading forever when the guess is wrong, and the station already
        // told us what it is sending.
        // Defaults are right for a broadcast: no seek index to prebuild,
        // because there is nothing to seek to.
        let options = FormatOptions::default();
        let format: Box<dyn FormatReader> = match codec {
            Codec::Mp3 => Box::new(
                MpaReader::try_new(mss, options)
                    .map_err(|e| Error::Data(format!("cannot read MP3 stream: {e}")))?,
            ),
            Codec::Aac => Box::new(
                AdtsReader::try_new(mss, options)
                    .map_err(|e| Error::Data(format!("cannot read AAC stream: {e}")))?,
            ),
        };

        let track = format
            .first_track(TrackType::Audio)
            .ok_or_else(|| Error::Data(format!("{codec:?} stream has no audio track")))?;
        let track_id = track.id;
        let Some(CodecParameters::Audio(params)) = track.codec_params.as_ref() else {
            return Err(Error::Data(format!(
                "{codec:?} stream did not describe its audio codec"
            )));
        };
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|e| Error::Data(format!("no decoder for {codec:?}: {e}")))?;

        Ok(Self {
            format,
            decoder,
            track_id,
        })
    }

    /// Next packet of audio. `Ok(None)` is a clean end of stream.
    ///
    /// Isolated decode errors are skipped: a broadcast picked up mid-frame, or
    /// a chunk dropped under load, produces a corrupt packet the decoder
    /// recovers from on the next one, and disconnecting over a click would be
    /// worse. But an *unbroken run* of failures means the codec cannot decode
    /// this stream at all, and silently skipping forever is indistinguishable
    /// from a hang — so it is reported instead.
    pub fn next_packet(&mut self) -> Result<Option<DecodedPacket>> {
        const MAX_CONSECUTIVE_ERRORS: u32 = 128;
        let mut consecutive = 0u32;
        let mut last_error = String::new();
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) | Err(_) => return Ok(None),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(buffer) => {
                    let spec = buffer.spec().clone();
                    let count = buffer.samples_interleaved();
                    if count == 0 {
                        continue;
                    }
                    let mut samples = vec![0f32; count];
                    buffer.copy_to_slice_interleaved(&mut samples[..]);
                    return Ok(Some(DecodedPacket {
                        samples,
                        channels: spec.channels().count() as u16,
                        sample_rate: spec.rate(),
                    }));
                }
                Err(symphonia::core::errors::Error::DecodeError(message)) => {
                    consecutive += 1;
                    last_error = message.to_string();
                    if consecutive >= MAX_CONSECUTIVE_ERRORS {
                        return Err(Error::Data(format!(
                            "decoder rejected {MAX_CONSECUTIVE_ERRORS} packets in a row \
                             ({last_error}) — this stream's codec variant is not supported"
                        )));
                    }
                }
                Err(e) => {
                    return Err(Error::Data(format!("decode failed: {e} ({last_error})")))
                }
            }
        }
    }
}

/// Playable stream of samples: a rodio source fed by the decoder thread.
pub struct SampleStream {
    packets: std::sync::mpsc::Receiver<DecodedPacket>,
    current: Vec<f32>,
    index: usize,
    channels: u16,
    sample_rate: u32,
    /// Decoded packets waiting in the channel, when someone cares. The
    /// channel cannot report its own occupancy, so the sender increments and
    /// this side decrements — radio wires it (buffer health is a real
    /// question for a network source), files do not (disk is not a network).
    gauge: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
}

impl SampleStream {
    pub fn new(
        packets: std::sync::mpsc::Receiver<DecodedPacket>,
        first: DecodedPacket,
    ) -> Self {
        Self {
            packets,
            channels: first.channels,
            sample_rate: first.sample_rate,
            current: first.samples,
            index: 0,
            gauge: None,
        }
    }

    /// Count channel occupancy into `gauge`. The sender must increment the
    /// same counter after each successful send.
    pub fn with_gauge(
        mut self,
        gauge: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) -> Self {
        self.gauge = Some(gauge);
        self
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}

impl Iterator for SampleStream {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        loop {
            if self.index < self.current.len() {
                let s = self.current[self.index];
                self.index += 1;
                return Some(s);
            }
            // A gap longer than this means the stream is gone, not slow.
            let packet = self.packets.recv_timeout(Duration::from_secs(20)).ok()?;
            if let Some(gauge) = &self.gauge {
                // Saturating: a packet the sender failed to count must not
                // wrap the gauge to usize::MAX and report a full buffer.
                let _ = gauge.fetch_update(
                    std::sync::atomic::Ordering::Relaxed,
                    std::sync::atomic::Ordering::Relaxed,
                    |v| Some(v.saturating_sub(1)),
                );
            }
            self.channels = packet.channels;
            self.sample_rate = packet.sample_rate;
            self.current = packet.samples;
            self.index = 0;
        }
    }
}

impl rodio::Source for SampleStream {
    fn current_span_len(&self) -> Option<usize> {
        None // continuous
    }

    fn channels(&self) -> rodio::ChannelCount {
        // A codec reporting zero channels would otherwise panic the mixer.
        rodio::ChannelCount::new(self.channels).unwrap_or(rodio::ChannelCount::MIN)
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        rodio::SampleRate::new(self.sample_rate)
            .unwrap_or(rodio::SampleRate::new(44_100).expect("44100 is non-zero"))
    }

    fn total_duration(&self) -> Option<Duration> {
        None // radio does not end
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::sync_channel;

    fn packet(samples: &[f32]) -> DecodedPacket {
        DecodedPacket {
            samples: samples.to_vec(),
            channels: 2,
            sample_rate: 44100,
        }
    }

    #[test]
    fn samples_flow_across_packet_boundaries() {
        let (tx, rx) = sync_channel(4);
        tx.send(packet(&[0.3, 0.4])).unwrap();
        drop(tx);
        let mut stream = SampleStream::new(rx, packet(&[0.1, 0.2]));
        assert_eq!(stream.by_ref().take(4).collect::<Vec<_>>(), [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(stream.next(), None, "ends when the decoder stops");
    }

    #[test]
    fn format_comes_from_the_first_packet() {
        let (_tx, rx) = sync_channel(1);
        let stream = SampleStream::new(
            rx,
            DecodedPacket {
                samples: vec![0.0],
                channels: 1,
                sample_rate: 22050,
            },
        );
        assert_eq!(stream.channels(), 1);
        assert_eq!(stream.sample_rate(), 22050);
        assert_eq!(rodio::Source::total_duration(&stream), None);
        assert_eq!(rodio::Source::current_span_len(&stream), None);
    }
}

// ---- local files -------------------------------------------------------

/// What a file says about itself, read from its own tags during probe.
#[derive(Debug, Clone, Default)]
pub struct FileTags {
    pub artist: Option<String>,
    pub title: Option<String>,
    pub album: Option<String>,
    /// Whole-track duration in seconds, when the container states it.
    pub duration_secs: Option<f64>,
}

/// A decoder bound to a local file.
///
/// Everything the live path forbids is correct here, and the reasons invert:
/// a file has an end, so probing terminates; it is seekable, so symphonia may
/// rewind to try formats; and the probe is also what collects the ID3v2 /
/// Vorbis-comment tags that identification needs. The never-probe rule was a
/// statement about endless streams, not about symphonia.
pub struct FileDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
}

impl FileDecoder {
    pub fn open(path: &std::path::Path) -> Result<(Self, FileTags)> {
        use symphonia::core::formats::probe::Hint;
        use symphonia::core::meta::{MetadataOptions, StandardTag};

        let file = std::fs::File::open(path)
            .map_err(|e| Error::Data(format!("cannot open {}: {e}", path.display())))?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let mut format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| Error::Data(format!("unrecognised audio file: {e}")))?;

        let mut tags = FileTags::default();
        if let Some(rev) = format.metadata().skip_to_latest() {
            for tag in &rev.media.tags {
                match &tag.std {
                    Some(StandardTag::Artist(v)) => tags.artist = Some(v.to_string()),
                    Some(StandardTag::TrackTitle(v)) => tags.title = Some(v.to_string()),
                    Some(StandardTag::Album(v)) => tags.album = Some(v.to_string()),
                    _ => {}
                }
            }
        }

        let track = format
            .first_track(TrackType::Audio)
            .ok_or_else(|| Error::Data("file has no audio track".into()))?;
        let track_id = track.id;
        tags.duration_secs = match (track.time_base, track.duration) {
            // A Duration is a tick count in the track's timebase, so it reads
            // as a Timestamp measured from zero.
            (Some(tb), Some(dur)) => tb
                .calc_time(symphonia::core::units::Timestamp::new(dur.get() as i64))
                .map(|t| t.as_secs_f64()),
            _ => None,
        };
        let Some(CodecParameters::Audio(params)) = track.codec_params.as_ref() else {
            return Err(Error::Data("file did not describe its audio codec".into()));
        };
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .map_err(|e| Error::Data(format!("no decoder for this file: {e}")))?;

        Ok((
            Self {
                format,
                decoder,
                track_id,
            },
            tags,
        ))
    }

    /// Jump to a position, in seconds from the start.
    pub fn seek_to(&mut self, seconds: f64) -> Result<f64> {
        use symphonia::core::formats::{SeekMode, SeekTo};
        use symphonia::core::units::Time;

        let seconds = seconds.max(0.0);
        let time = Time::try_new(seconds as i64, (seconds.fract() * 1e9) as u32)
            .unwrap_or(Time::ZERO);
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time,
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|e| Error::Data(format!("seek failed: {e}")))?;
        // Stale decoder state from before the jump would smear into the new
        // position as a click or a burst of garbage.
        self.decoder.reset();
        let ts = seeked.actual_ts.get();
        Ok(self
            .format
            .first_track(TrackType::Audio)
            .and_then(|t| t.time_base)
            .map(|tb| {
                tb.calc_time_saturating(symphonia::core::units::Timestamp::new(ts))
                    .as_secs_f64()
            })
            .unwrap_or(seconds))
    }

    /// Next packet of audio. `Ok(None)` is the end of the file.
    pub fn next_packet(&mut self) -> Result<Option<DecodedPacket>> {
        // Files use the same skip-isolated-errors loop as streams: one corrupt
        // frame in a download is a click, not a reason to stop the song.
        const MAX_CONSECUTIVE_ERRORS: u32 = 128;
        let mut consecutive = 0u32;
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) | Err(_) => return Ok(None),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(buffer) => {
                    let spec = buffer.spec().clone();
                    let count = buffer.samples_interleaved();
                    if count == 0 {
                        continue;
                    }
                    let mut samples = vec![0f32; count];
                    buffer.copy_to_slice_interleaved(&mut samples[..]);
                    return Ok(Some(DecodedPacket {
                        samples,
                        channels: spec.channels().count() as u16,
                        sample_rate: spec.rate(),
                    }));
                }
                Err(symphonia::core::errors::Error::DecodeError(_)) => {
                    consecutive += 1;
                    if consecutive >= MAX_CONSECUTIVE_ERRORS {
                        return Err(Error::Data(
                            "file is corrupt: the decoder rejected 128 packets in a row".into(),
                        ));
                    }
                }
                Err(e) => return Err(Error::Data(format!("decode failed: {e}"))),
            }
        }
    }
}

#[cfg(test)]
mod file_tests {
    use super::*;

    /// A one-second 440 Hz mono WAV written from scratch — the fixture is the
    /// test's own arithmetic, so nothing binary is checked in.
    fn write_test_wav(path: &std::path::Path, seconds: f64) -> usize {
        const RATE: u32 = 44_100;
        let n = (RATE as f64 * seconds) as usize;
        let mut pcm = Vec::with_capacity(n * 2);
        for i in 0..n {
            let t = i as f64 / RATE as f64;
            let v = (t * 440.0 * std::f64::consts::TAU).sin();
            pcm.extend_from_slice(&((v * 0.5 * i16::MAX as f64) as i16).to_le_bytes());
        }
        let mut wav = Vec::with_capacity(44 + pcm.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&RATE.to_le_bytes());
        wav.extend_from_slice(&(RATE * 2).to_le_bytes()); // byte rate
        wav.extend_from_slice(&2u16.to_le_bytes()); // block align
        wav.extend_from_slice(&16u16.to_le_bytes()); // bits
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(&pcm);
        std::fs::write(path, wav).expect("write test wav");
        n
    }

    fn temp_wav(name: &str, seconds: f64) -> (std::path::PathBuf, usize) {
        let path = std::env::temp_dir().join(format!("pulse-{name}-{}.wav", std::process::id()));
        let n = write_test_wav(&path, seconds);
        (path, n)
    }

    #[test]
    fn a_file_decodes_to_exactly_its_own_samples() {
        let (path, expected) = temp_wav("full", 1.0);
        let (mut dec, tags) = FileDecoder::open(&path).expect("open");
        assert!((tags.duration_secs.unwrap() - 1.0).abs() < 0.01, "{tags:?}");
        let mut total = 0usize;
        let mut peak = 0f32;
        while let Some(p) = dec.next_packet().expect("decode") {
            assert_eq!(p.channels, 1);
            assert_eq!(p.sample_rate, 44_100);
            total += p.samples.len();
            peak = p.samples.iter().fold(peak, |m, s| m.max(s.abs()));
        }
        assert_eq!(total, expected, "every sample accounted for");
        // The sine was written at half scale; silence or garbage would miss.
        assert!((peak - 0.5).abs() < 0.02, "peak {peak}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn seeking_discards_exactly_the_skipped_audio() {
        let (path, expected) = temp_wav("seek", 2.0);
        let (mut dec, _) = FileDecoder::open(&path).expect("open");
        let landed = dec.seek_to(1.0).expect("seek");
        assert!((landed - 1.0).abs() < 0.05, "landed at {landed}");
        let mut remaining = 0usize;
        while let Some(p) = dec.next_packet().expect("decode") {
            remaining += p.samples.len();
        }
        let want = expected / 2;
        let tolerance = 4096; // one packet either side of the cut
        assert!(
            remaining.abs_diff(want) <= tolerance,
            "remaining {remaining}, wanted about {want}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_unrecognisable_file_fails_at_open_not_at_play() {
        let path = std::env::temp_dir().join(format!("pulse-junk-{}.wav", std::process::id()));
        std::fs::write(&path, b"this is not audio at all, not even close").unwrap();
        assert!(FileDecoder::open(&path).is_err());
        let _ = std::fs::remove_file(&path);
    }
}

/// The artwork a file carries inside itself — the downloader embeds each
/// track's cover, so this is the common case, not a bonus. Returns the mime
/// and raw bytes of the first embedded visual, or None.
pub fn file_cover(path: &std::path::Path) -> Result<Option<(String, Vec<u8>)>> {
    let (mut decoder, _) = FileDecoder::open(path)?;
    Ok(decoder.take_cover())
}

impl FileDecoder {
    /// First embedded visual, if the container carries one.
    pub fn take_cover(&mut self) -> Option<(String, Vec<u8>)> {
        let rev = self.format.metadata().skip_to_latest()?.clone();
        let visual = rev.media.visuals.into_iter().next()?;
        let mime = visual
            .media_type
            .unwrap_or_else(|| "image/jpeg".to_string());
        Some((mime, visual.data.into_vec()))
    }
}
