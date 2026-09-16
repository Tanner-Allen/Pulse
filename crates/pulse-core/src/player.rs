//! Audio output for a live stream.
//!
//! The awkward part is a mismatch of expectations: decoders want a seekable
//! file, and a radio stream is an endless pipe. [`LiveSource`] bridges that —
//! it hands the decoder bytes as they arrive off the network and answers the
//! one seek question a decoder legitimately asks of a live source ("where am
//! I?"), refusing the rest rather than pretending.
//!
//! The reader thread owns the [`IcyStream`] and does both jobs at once:
//! audio bytes go to the decoder, now-playing events go to the caller.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::stream::{IcyStream, NowPlaying, StreamInfo};
use crate::{Error, Result};

/// Chunks of network audio held before the decoder. Roughly a few seconds at
/// typical radio bitrates: enough to ride out jitter, small enough that
/// "stop" is not followed by seconds of stale sound.
const AUDIO_BACKLOG_CHUNKS: usize = 64;

/// How much of the stream's opening is kept rewindable.
///
/// Decoders probe: they read a stretch of the head looking for a sync word or
/// container, then seek back to the start to decode properly. A source that
/// refuses every seek does not make them fail cleanly — with AAC it **hangs**,
/// which cost 28% of stations before this buffer existed. One megabyte is
/// several seconds of radio, far more than any probe needs, and it is the only
/// memory the player holds beyond the network backlog.
const REWINDABLE_HEAD: usize = 1024 * 1024;

/// A decoder's view of a stream that is still arriving.
///
/// The receiver is behind a `Mutex` only to satisfy the decoder's `Sync`
/// bound — exactly one thread ever reads it, so the lock is never contended.
pub struct LiveSource {
    chunks: Mutex<Receiver<Vec<u8>>>,
    /// The opening of the stream, retained so a probe can rewind into it.
    head: Vec<u8>,
    /// Bytes arrived but not yet handed out, once past the head.
    pending: Vec<u8>,
    pending_offset: usize,
    /// Logical read position from the start of the stream.
    position: u64,
    /// Total bytes pulled off the network, i.e. the furthest position reached.
    received: u64,
    stopping: Arc<AtomicBool>,
}

impl LiveSource {
    fn new(chunks: Receiver<Vec<u8>>, stopping: Arc<AtomicBool>) -> Self {
        Self {
            chunks: Mutex::new(chunks),
            head: Vec::new(),
            pending: Vec::new(),
            pending_offset: 0,
            position: 0,
            received: 0,
            stopping,
        }
    }

    /// Pull one chunk from the network. `false` means the stream has ended.
    fn fill(&mut self) -> bool {
        loop {
            if self.stopping.load(Ordering::Relaxed) {
                return false;
            }
            let received = self
                .chunks
                .lock()
                .expect("audio channel lock")
                .recv_timeout(Duration::from_millis(500));
            match received {
                Ok(next) => {
                    if next.is_empty() {
                        continue;
                    }
                    self.received += next.len() as u64;
                    // Grow the rewindable head until it is full; after that
                    // the stream is forward-only and says so.
                    if self.head.len() < REWINDABLE_HEAD {
                        let room = REWINDABLE_HEAD - self.head.len();
                        let take = room.min(next.len());
                        self.head.extend_from_slice(&next[..take]);
                        if take < next.len() {
                            self.pending = next[take..].to_vec();
                            self.pending_offset = 0;
                        }
                    } else {
                        self.pending = next;
                        self.pending_offset = 0;
                    }
                    return true;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return false,
            }
        }
    }
}

impl Read for LiveSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            // Serving from the retained head, either because we rewound into
            // it or because the stream has not outgrown it yet.
            if self.position < self.head.len() as u64 {
                let start = self.position as usize;
                let n = out.len().min(self.head.len() - start);
                out[..n].copy_from_slice(&self.head[start..start + n]);
                self.position += n as u64;
                return Ok(n);
            }
            if self.pending_offset < self.pending.len() {
                let n = out.len().min(self.pending.len() - self.pending_offset);
                out[..n]
                    .copy_from_slice(&self.pending[self.pending_offset..self.pending_offset + n]);
                self.pending_offset += n;
                self.position += n as u64;
                return Ok(n);
            }
            if !self.fill() {
                return Ok(0); // end of stream, so the decoder finishes cleanly
            }
        }
    }
}

impl Seek for LiveSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let target = match pos {
            SeekFrom::Start(n) => n,
            SeekFrom::Current(delta) => self.position.saturating_add_signed(delta),
            // The end of a live stream is not a place.
            SeekFrom::End(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "a live radio stream has no end to seek from",
                ))
            }
        };
        if target == self.position {
            return Ok(target);
        }
        // Backwards is only possible inside the retained head.
        if target < self.position {
            if target <= self.head.len() as u64 {
                self.position = target;
                return Ok(target);
            }
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "cannot rewind past the retained head of a live stream",
            ));
        }
        // Forwards is possible by discarding, but only within what has already
        // arrived — waiting for a future position would stall the decoder.
        if target <= self.received {
            let mut scratch = [0u8; 8192];
            while self.position < target {
                let want = ((target - self.position) as usize).min(scratch.len());
                let n = self.read(&mut scratch[..want])?;
                if n == 0 {
                    break;
                }
            }
            return Ok(self.position);
        }
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "cannot seek beyond what a live stream has broadcast",
        ))
    }
}

/// A running playback session. Dropping it stops the audio.
pub struct Playback {
    pub info: StreamInfo,
    /// Live EQ controls; shared with the audio path, safe to poke anytime.
    pub eq: Arc<crate::eq::EqHandle>,
    events: Receiver<NowPlaying>,
    stopping: Arc<AtomicBool>,
    /// Set by the reader when the stream itself ran out, so a drop can be
    /// told apart from a stop.
    ended: Arc<AtomicBool>,
    /// Decoded packets queued ahead of the sound card, 0..=32 — the health
    /// of a network source, measured rather than implied.
    buffered: Arc<std::sync::atomic::AtomicUsize>,
    /// The device that actually opened; `None` means the system default.
    device: Option<String>,
    reader: Option<std::thread::JoinHandle<()>>,
    _player: rodio::Player,
    _sink: rodio::MixerDeviceSink,
}

impl Playback {
    /// Now-playing changes seen since the last call. Never blocks.
    /// True once the far end stopped sending. A station that is merely quiet
    /// is not ended -- this is the socket closing or failing, not silence.
    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
    }

    /// Fill of the decode-ahead buffer, 0.0..=1.0 over its 32-packet bound.
    pub fn buffer_fill(&self) -> f32 {
        (self.buffered.load(Ordering::Relaxed) as f32 / 32.0).min(1.0)
    }

    /// The output device this playback opened on; `None` = system default.
    pub fn device(&self) -> Option<&str> {
        self.device.as_deref()
    }

    pub fn drain_events(&self) -> Vec<NowPlaying> {
        self.events.try_iter().collect()
    }

    pub fn set_volume(&self, volume: f32) {
        self._player.set_volume(volume.clamp(0.0, 1.0));
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        // Detach rather than join. The reader spends its life inside a
        // blocking body read, and reqwest's blocking client exposes no read
        // timeout — against a stalled server that read returns on TCP
        // keepalive terms, which on Windows is hours. A join here therefore
        // wedges the player thread (Stop, next station, everything) behind a
        // dead socket. Detached, the thread notices `stopping` at its next
        // chunk and exits; if the socket truly never yields, one parked
        // thread per abandoned stall is the cost, and the process reaps it.
        drop(self.reader.take());
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Output devices by name, default first. Names come from the OS and are
/// shown verbatim.
pub fn output_devices() -> Vec<String> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    let host = rodio::cpal::default_host();
    let default = host
        .default_output_device()
        .and_then(|d| d.description().ok())
        .map(|d| d.name().to_string());
    let mut names: Vec<String> = Vec::new();
    if let Some(d) = default {
        names.push(d);
    }
    if let Ok(devices) = host.output_devices() {
        for device in devices {
            if let Ok(name) = device.description().map(|d| d.name().to_string()) {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    names
}

/// Open a sink on the named device, or the default when `None` — and say
/// which device actually opened, because a name can refer to hardware that
/// was unplugged a minute ago, and silence with no explanation is the worst
/// answer an audio path can give. A vanished device falls back to the
/// default and the caller reports the fallback rather than hiding it.
fn open_sink(device: Option<&str>) -> Result<(rodio::MixerDeviceSink, Option<String>)> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    if let Some(wanted) = device {
        let found = rodio::cpal::default_host()
            .output_devices()
            .ok()
            .and_then(|mut devices| {
                devices.find(|d| {
                    d.description().map(|desc| desc.name() == wanted).unwrap_or(false)
                })
            });
        if let Some(dev) = found {
            if let Ok(sink) =
                rodio::DeviceSinkBuilder::from_device(dev).and_then(|b| b.open_stream())
            {
                return Ok((sink, Some(wanted.to_string())));
            }
        }
    }
    let sink = rodio::DeviceSinkBuilder::open_default_sink()
        .map_err(|e| Error::Data(format!("no audio output device: {e}")))?;
    Ok((sink, None))
}

/// Decode and play a connected stream, reporting now-playing as it goes.
///
/// The codec comes from the stream's own content type rather than from
/// sniffing: the decoder cannot rewind a live source to try formats in turn,
/// so guessing wrong is unrecoverable.
pub fn play(stream: IcyStream, device: Option<&str>) -> Result<Playback> {
    let info = stream.info.clone();
    let codec = Codec::from_content_type(info.content_type.as_deref()).ok_or_else(|| {
        Error::Data(format!(
            "unsupported stream format: {}",
            info.content_type.as_deref().unwrap_or("unknown")
        ))
    })?;

    let (event_rx, samples, stopping, ended, buffered, reader) = start_decoding(stream, codec)?;

    // The EQ sits between decoder and sink for radio exactly as for files —
    // one audio path, one set of controls.
    let eq = Arc::new(crate::eq::EqHandle::default());
    let samples = crate::eq::EqSource::new(samples, Arc::clone(&eq));
    // Last in the chain: the EQ can push a loud master well past full scale.
    let samples = crate::limiter::LimiterSource::new(samples);

    let (mut sink, device_opened) = open_sink(device)?;
    // Stopping playback is the expected end of a session, not a warning.
    sink.log_on_drop(false);
    let player = rodio::Player::connect_new(sink.mixer());
    player.append(samples);

    Ok(Playback {
        buffered,
        device: device_opened,
        info,
        eq,
        events: event_rx,
        stopping,
        ended,
        reader: Some(reader),
        _player: player,
        _sink: sink,
    })
}

/// How long to wait for the first decoded packet before calling the stream
/// unplayable. Probing plus buffering is a couple of seconds at worst.
const FIRST_PACKET_TIMEOUT: Duration = Duration::from_secs(25);

type DecodeStart = (
    Receiver<NowPlaying>,
    crate::decode::SampleStream,
    // stopping, then ended -- the second says the stream ran out rather than
    // being told to stop, which is what makes a reconnect distinguishable
    // from a listener pressing the button.
    Arc<AtomicBool>,
    Arc<AtomicBool>,
    // Occupancy of the decoded-packet channel, shared with the decoder.
    Arc<std::sync::atomic::AtomicUsize>,
    std::thread::JoinHandle<()>,
);

/// Wire the network reader to the decoder and wait for the first packet, so a
/// stream that cannot be decoded fails here rather than in silence.
fn start_decoding(stream: IcyStream, codec: Codec) -> Result<DecodeStart> {
    let (audio_tx, audio_rx) = sync_channel::<Vec<u8>>(AUDIO_BACKLOG_CHUNKS);
    let (event_tx, event_rx) = sync_channel::<NowPlaying>(64);
    let stopping = Arc::new(AtomicBool::new(false));
    let ended = Arc::new(AtomicBool::new(false));

    let reader = {
        let stopping = Arc::clone(&stopping);
        let ended = Arc::clone(&ended);
        std::thread::Builder::new()
            .name("pulse-stream-reader".into())
            .spawn(move || read_loop(stream, audio_tx, event_tx, stopping, ended))?
    };

    let source = LiveSource::new(audio_rx, Arc::clone(&stopping));
    let (packet_tx, packet_rx) = sync_channel::<crate::decode::DecodedPacket>(32);
    let gauge = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (init_tx, init_rx) = sync_channel::<std::result::Result<crate::decode::DecodedPacket, String>>(1);
    {
        let stopping = Arc::clone(&stopping);
        let gauge = Arc::clone(&gauge);
        std::thread::Builder::new()
            .name("pulse-decoder".into())
            .spawn(move || {
                let mut decoder = match crate::decode::LiveDecoder::open(source, codec) {
                    Ok(d) => d,
                    Err(e) => {
                        let _ = init_tx.send(Err(e.to_string()));
                        return;
                    }
                };
                match decoder.next_packet() {
                    Ok(Some(first)) => {
                        if init_tx.send(Ok(first)).is_err() {
                            return;
                        }
                    }
                    Ok(None) => {
                        let _ = init_tx.send(Err("stream produced no audio".into()));
                        return;
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(e.to_string()));
                        return;
                    }
                }
                while !stopping.load(Ordering::Relaxed) {
                    match decoder.next_packet() {
                        Ok(Some(packet)) => {
                            if packet_tx.send(packet).is_err() {
                                break;
                            }
                            gauge.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
            })?;
    }

    let first = match init_rx.recv_timeout(FIRST_PACKET_TIMEOUT) {
        Ok(Ok(packet)) => packet,
        Ok(Err(message)) => {
            stopping.store(true, Ordering::Relaxed);
            return Err(Error::Data(message));
        }
        Err(_) => {
            stopping.store(true, Ordering::Relaxed);
            return Err(Error::Data(format!(
                "no audio decoded from this {codec:?} stream within {}s",
                FIRST_PACKET_TIMEOUT.as_secs()
            )));
        }
    };
    let samples =
        crate::decode::SampleStream::new(packet_rx, first).with_gauge(Arc::clone(&gauge));

    Ok((event_rx, samples, stopping, ended, gauge, reader))
}

fn read_loop(
    mut stream: IcyStream,
    audio: SyncSender<Vec<u8>>,
    events: SyncSender<NowPlaying>,
    stopping: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
) {
    let mut buf = vec![0u8; 16 * 1024];
    while !stopping.load(Ordering::Relaxed) {
        match stream.read_chunk_bytes(&mut buf) {
            // The far end went away. Distinct from a stop request, which also
            // sets `stopping` below -- without this flag the two exits are
            // indistinguishable, and a dead stream looked exactly like a
            // listener pressing stop: silence, with the transport still
            // claiming to be live.
            Ok(None) | Err(_) => {
                ended.store(true, Ordering::Relaxed);
                break;
            }
            Ok(Some((audio_bytes, found))) => {
                for event in found {
                    // A full event queue means nobody is reading them; the
                    // audio matters more than the backlog.
                    let _ = events.try_send(event);
                }
                if !audio_bytes.is_empty() {
                    match audio.try_send(audio_bytes) {
                        Ok(()) => {}
                        // Backlog full: the network is ahead of the sound
                        // card. Dropping the newest chunk is wrong for a file
                        // and right for live radio, where being current beats
                        // being complete.
                        Err(TrySendError::Full(_)) => {}
                        // Nobody is draining the audio any more, which means
                        // playback is over rather than the stream being at
                        // fault. Not an ending to report.
                        Err(TrySendError::Disconnected(_)) => break,
                    }
                }
            }
        }
    }
    stopping.store(true, Ordering::Relaxed);
}

/// Decode a bounded stretch of a stream to a WAV file instead of the speakers.
///
/// This exists to make playback verifiable. "It ran without erroring" does not
/// prove a decoder produced audio; a WAV whose samples can be measured does.
pub fn record(stream: IcyStream, path: &std::path::Path, take: Duration) -> Result<()> {
    use rodio::source::Source as _;

    let codec = Codec::from_content_type(stream.info.content_type.as_deref()).ok_or_else(|| {
        Error::Data(format!(
            "unsupported stream format: {}",
            stream.info.content_type.as_deref().unwrap_or("unknown")
        ))
    })?;
    let (_events, samples, stopping, _ended, _gauge, reader) = start_decoding(stream, codec)?;
    // Through the limiter, as playback is. A capture that skips it is not a
    // recording of what the speakers get -- and the limiter is the one stage
    // that is never off. The EQ stays out: that is the listener's setting,
    // not part of the signal path being captured.
    let samples = crate::limiter::LimiterSource::new(samples);
    let result = rodio::wav_to_file(samples.take_duration(take), path)
        .map_err(|e| Error::Data(format!("wav write failed: {e}")));

    stopping.store(true, Ordering::Relaxed);
    let _ = reader.join();
    result
}

// ---- local files -------------------------------------------------------

/// A local file playing through the same decode -> sink path as radio.
///
/// The differences from [`Playback`] are exactly the ones the medium forces:
/// a position exists, seeking exists, and the audio ends.
pub struct FilePlayback {
    pub tags: crate::decode::FileTags,
    /// Live EQ controls; shared with the audio path, safe to poke anytime.
    pub eq: Arc<crate::eq::EqHandle>,
    stopping: Arc<AtomicBool>,
    /// A pending seek, in seconds. The decoder thread takes it when it next
    /// looks — one slot, newest wins, which is what dragging a bar produces.
    seek_request: Arc<Mutex<Option<f64>>>,
    /// Milliseconds of audio decoded so far. Runs slightly ahead of what is
    /// audible by the packet backlog (small; the channel is bounded at 4).
    position_ms: Arc<std::sync::atomic::AtomicU64>,
    /// Set by the decoder thread when the file ran out on its own.
    finished: Arc<AtomicBool>,
    decoder_thread: Option<std::thread::JoinHandle<()>>,
    player: rodio::Player,
    _sink: rodio::MixerDeviceSink,
}

impl FilePlayback {
    /// Hold the sound where it is. A file has a place to come back to, so it
    /// pauses; radio has none, which is why only this half of the player
    /// offers it. Decoding stops against the bounded channel on its own.
    pub fn set_paused(&self, paused: bool) {
        if paused {
            self.player.pause();
        } else {
            self.player.play();
        }
    }

    pub fn is_paused(&self) -> bool {
        self.player.is_paused()
    }

    pub fn seek(&self, seconds: f64) {
        *self.seek_request.lock().expect("seek slot") = Some(seconds);
    }

    pub fn position_secs(&self) -> f64 {
        self.position_ms.load(Ordering::Relaxed) as f64 / 1000.0
    }

    /// True once the decoder reached the end of the file. The last buffered
    /// moments may still be sounding.
    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub fn set_volume(&self, volume: f32) {
        self.player.set_volume(volume.clamp(0.0, 1.0));
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        if let Some(handle) = self.decoder_thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for FilePlayback {
    fn drop(&mut self) {
        self.shutdown();
    }
}

type FileDecodeStart = (
    crate::decode::FileTags,
    crate::decode::SampleStream,
    Arc<AtomicBool>,
    Arc<Mutex<Option<f64>>>,
    Arc<std::sync::atomic::AtomicU64>,
    Arc<AtomicBool>,
    std::thread::JoinHandle<()>,
);

/// Open a file, decode its first packet synchronously (a file that cannot
/// decode should fail here, not in silence), and stream the rest from a
/// thread.
///
/// The packet channel is bounded at FOUR, not thirty-two, and not unbounded:
/// a file decodes as fast as the CPU allows, so any slack here is audio
/// already committed ahead of the playhead — after a seek, that backlog is
/// the wrong part of the song. Four packets is under half a second.
fn start_file_decoding(
    path: &std::path::Path,
    from: Option<f64>,
) -> Result<FileDecodeStart> {
    let (mut decoder, tags) = crate::decode::FileDecoder::open(path)?;
    // Seek BEFORE the first packet is decoded: that packet is committed to
    // the stream unconditionally, so a seek applied after it always leaks a
    // blip of 0:00 into the output — which for record_file corrupts the very
    // artifact meant to verify seeking.
    let mut start_ms = 0u64;
    if let Some(seconds) = from {
        if let Ok(actual) = decoder.seek_to(seconds) {
            start_ms = (actual * 1000.0) as u64;
        }
    }
    let first = decoder
        .next_packet()?
        .ok_or_else(|| Error::Data("file contains no decodable audio".into()))?;

    let stopping = Arc::new(AtomicBool::new(false));
    let seek_request: Arc<Mutex<Option<f64>>> = Arc::new(Mutex::new(None));
    let position_ms = Arc::new(std::sync::atomic::AtomicU64::new(start_ms));
    let finished = Arc::new(AtomicBool::new(false));
    let (packet_tx, packet_rx) = sync_channel::<crate::decode::DecodedPacket>(4);

    let thread = {
        let stopping = Arc::clone(&stopping);
        let seek_request = Arc::clone(&seek_request);
        let position_ms = Arc::clone(&position_ms);
        let finished = Arc::clone(&finished);
        std::thread::Builder::new()
            .name("pulse-file-decoder".into())
            .spawn(move || {
                'outer: while !stopping.load(Ordering::Relaxed) {
                    if let Some(seconds) = seek_request.lock().expect("seek slot").take() {
                        if let Ok(actual) = decoder.seek_to(seconds) {
                            position_ms.store((actual * 1000.0) as u64, Ordering::Relaxed);
                        }
                    }
                    match decoder.next_packet() {
                        Ok(Some(packet)) => {
                            let ms = packet.samples.len() as u64 * 1000
                                / (packet.channels.max(1) as u64
                                    * packet.sample_rate.max(1) as u64);
                            position_ms.fetch_add(ms, Ordering::Relaxed);
                            // try_send in a loop rather than send: a blocking
                            // send on a full channel would ignore stop and
                            // seek until the sink drained, and a stopped sink
                            // never drains — that is a deadlock, not a wait.
                            let mut item = Some(packet);
                            while let Some(p) = item.take() {
                                match packet_tx.try_send(p) {
                                    Ok(()) => break,
                                    Err(TrySendError::Full(p)) => {
                                        if stopping.load(Ordering::Relaxed)
                                            || seek_request
                                                .lock()
                                                .expect("seek slot")
                                                .is_some()
                                        {
                                            continue 'outer;
                                        }
                                        item = Some(p);
                                        std::thread::sleep(Duration::from_millis(10));
                                    }
                                    Err(TrySendError::Disconnected(_)) => break 'outer,
                                }
                            }
                        }
                        Ok(None) => {
                            finished.store(true, Ordering::Relaxed);
                            break;
                        }
                        Err(_) => {
                            // The song ends early rather than stranding the
                            // transport at "playing" with a dead seek slot.
                            // The error text is dropped here; the tick loop
                            // only knows "finished". ponytail: thread an
                            // error string through if this proves common.
                            finished.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            })?
    };

    let samples = crate::decode::SampleStream::new(packet_rx, first);
    Ok((tags, samples, stopping, seek_request, position_ms, finished, thread))
}

/// Play a local file through the default output device.
pub fn play_file(path: &std::path::Path, device: Option<&str>) -> Result<FilePlayback> {
    let (tags, samples, stopping, seek_request, position_ms, finished, thread) =
        start_file_decoding(path, None)?;

    let eq = Arc::new(crate::eq::EqHandle::default());
    let samples = crate::eq::EqSource::new(samples, Arc::clone(&eq));
    // Last in the chain: the EQ can push a loud master well past full scale.
    let samples = crate::limiter::LimiterSource::new(samples);

    let (mut sink, _device_opened) = open_sink(device)?;
    sink.log_on_drop(false);
    let player = rodio::Player::connect_new(sink.mixer());
    player.append(samples);

    Ok(FilePlayback {
        tags,
        eq,
        stopping,
        seek_request,
        position_ms,
        finished,
        decoder_thread: Some(thread),
        player,
        _sink: sink,
    })
}

/// Decode a bounded stretch of a file to WAV — the measurable proof path,
/// exactly as `record` is for streams. `from` seeks before the take.
pub fn record_file(
    path: &std::path::Path,
    out: &std::path::Path,
    from: Option<f64>,
    take: Duration,
) -> Result<crate::decode::FileTags> {
    use rodio::source::Source as _;

    let (tags, samples, stopping, _seek, _pos, _fin, thread) =
        start_file_decoding(path, from)?;
    // Same reasoning as the radio capture above.
    let samples = crate::limiter::LimiterSource::new(samples);
    let result = rodio::wav_to_file(samples.take_duration(take), out)
        .map_err(|e| Error::Data(format!("wav write failed: {e}")));
    stopping.store(true, Ordering::Relaxed);
    let _ = thread.join();
    result.map(|_| tags)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Mp3,
    Aac,
}

impl Codec {
    /// The MIME type handed to symphonia as a probe hint.
    pub fn mime_hint(self) -> &'static str {
        match self {
            Codec::Mp3 => "audio/mpeg",
            Codec::Aac => "audio/aac",
        }
    }

    pub fn from_content_type(content_type: Option<&str>) -> Option<Self> {
        let ct = content_type?.to_lowercase();
        // Icecast serves MP3 as audio/mpeg and AAC as audio/aac or audio/aacp
        // (the "p" is HE-AAC); ADTS AAC also appears as audio/aacp.
        if ct.contains("mpeg") && !ct.contains("mp4") {
            Some(Codec::Mp3)
        } else if ct.contains("aac") {
            Some(Codec::Aac)
        } else {
            None
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    // `Read` already arrives via `use super::*`; only Write is new here.
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::sync::mpsc::sync_channel;

    /// Serve a little audio over a real socket and then hang up, which is
    /// what a station dropping looks like from this side.
    fn hangs_up_after(bytes: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        std::thread::spawn(move || {
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let mut request = [0u8; 2048];
            let _ = sock.read(&mut request);
            let _ = sock.write_all(
                b"HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n",
            );
            let _ = sock.write_all(&vec![0u8; bytes]);
            // Dropping the socket here is the whole point of the fixture.
        });
        format!("http://{addr}/")
    }

    /// The distinction the reconnect is built on. Until 2026-08-19 `read_loop`
    /// set `stopping` on every exit, so a listener pressing stop and a socket
    /// dying were indistinguishable — and a dead stream left the transport
    /// reporting "playing" over silence, because nothing could tell that it
    /// had died.
    #[test]
    fn a_stream_that_hangs_up_reports_ended() {
        let url = hangs_up_after(16 * 1024);
        let client = crate::stream_client(None).expect("client");
        let stream = crate::IcyStream::connect(&client, &url).expect("connect");

        let (audio_tx, _audio_rx) = sync_channel(64);
        let (event_tx, _event_rx) = sync_channel(8);
        let stopping = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(AtomicBool::new(false));

        // Runs to completion: the server hangs up, so the loop returns.
        read_loop(
            stream,
            audio_tx,
            event_tx,
            Arc::clone(&stopping),
            Arc::clone(&ended),
        );

        assert!(
            ended.load(Ordering::Relaxed),
            "a hung-up stream must report `ended` so the player can re-dial it"
        );
    }

    /// The other half of the same distinction: being told to stop is not the
    /// stream failing, and must never schedule a reconnect.
    #[test]
    fn being_stopped_is_not_being_ended() {
        let url = hangs_up_after(16 * 1024);
        let client = crate::stream_client(None).expect("client");
        let stream = crate::IcyStream::connect(&client, &url).expect("connect");

        let (audio_tx, _audio_rx) = sync_channel(64);
        let (event_tx, _event_rx) = sync_channel(8);
        // Already stopping when the loop starts, so it exits by decision.
        let stopping = Arc::new(AtomicBool::new(true));
        let ended = Arc::new(AtomicBool::new(false));

        read_loop(
            stream,
            audio_tx,
            event_tx,
            Arc::clone(&stopping),
            Arc::clone(&ended),
        );

        assert!(
            !ended.load(Ordering::Relaxed),
            "a stop must not look like a drop, or stopping would reconnect"
        );
    }

    fn source_over(chunks: &[&[u8]]) -> (LiveSource, Arc<AtomicBool>) {
        let (tx, rx) = sync_channel(16);
        for c in chunks {
            tx.send(c.to_vec()).unwrap();
        }
        drop(tx);
        let stopping = Arc::new(AtomicBool::new(false));
        (LiveSource::new(rx, Arc::clone(&stopping)), stopping)
    }

    #[test]
    fn reads_across_chunk_boundaries_without_loss() {
        let (mut src, _stop) = source_over(&[b"abc", b"de", b"fgh"]);
        let mut out = Vec::new();
        src.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"abcdefgh");
    }

    #[test]
    fn a_short_buffer_takes_what_fits() {
        let (mut src, _stop) = source_over(&[b"abcdef"]);
        let mut buf = [0u8; 4];
        assert_eq!(src.read(&mut buf).unwrap(), 4);
        assert_eq!(&buf, b"abcd");
        assert_eq!(src.read(&mut buf).unwrap(), 2);
    }

    #[test]
    fn position_is_tracked() {
        let (mut src, _stop) = source_over(&[b"abcdef"]);
        let mut buf = [0u8; 4];
        assert_eq!(src.read(&mut buf).unwrap(), 4);
        assert_eq!(src.stream_position().unwrap(), 4);
    }

    /// The behaviour AAC decoding depends on: read a stretch of the opening,
    /// rewind to the start, and read it again identically.
    #[test]
    fn a_probe_can_rewind_into_the_head_and_reread() {
        let (mut src, _stop) = source_over(&[b"RIFFHEADER", b"payload-one", b"payload-two"]);
        let mut probe = [0u8; 12];
        src.read_exact(&mut probe).unwrap();
        assert_eq!(&probe, b"RIFFHEADERpa");

        assert_eq!(src.seek(SeekFrom::Start(0)).unwrap(), 0);
        let mut all = Vec::new();
        src.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"RIFFHEADERpayload-onepayload-two");
    }

    #[test]
    fn seeking_forward_skips_data_that_has_arrived() {
        let (mut src, _stop) = source_over(&[b"0123456789"]);
        let mut buf = [0u8; 2];
        src.read_exact(&mut buf).unwrap();
        assert_eq!(src.seek(SeekFrom::Start(6)).unwrap(), 6);
        let mut rest = Vec::new();
        src.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"6789");
    }

    #[test]
    fn the_future_and_the_end_are_not_seekable() {
        let (mut src, _stop) = source_over(&[b"abcdef"]);
        let mut buf = [0u8; 3];
        src.read_exact(&mut buf).unwrap();
        assert!(src.seek(SeekFrom::End(0)).is_err(), "no end exists");
        assert!(
            src.seek(SeekFrom::Start(1_000_000)).is_err(),
            "not yet broadcast"
        );
    }

    #[test]
    fn stopping_ends_the_stream_rather_than_hanging() {
        let (tx, rx) = sync_channel::<Vec<u8>>(4);
        let stopping = Arc::new(AtomicBool::new(true));
        let mut src = LiveSource::new(rx, stopping);
        let mut buf = [0u8; 8];
        assert_eq!(src.read(&mut buf).unwrap(), 0, "reads EOF, does not block");
        drop(tx);
    }

    #[test]
    fn every_codec_carries_a_probe_hint() {
        assert_eq!(Codec::Mp3.mime_hint(), "audio/mpeg");
        assert_eq!(Codec::Aac.mime_hint(), "audio/aac");
    }

    #[test]
    fn codecs_come_from_the_content_type() {
        assert_eq!(Codec::from_content_type(Some("audio/mpeg")), Some(Codec::Mp3));
        assert_eq!(Codec::from_content_type(Some("audio/aac")), Some(Codec::Aac));
        assert_eq!(Codec::from_content_type(Some("audio/aacp")), Some(Codec::Aac));
        assert_eq!(Codec::from_content_type(Some("AUDIO/MPEG")), Some(Codec::Mp3));
        assert_eq!(Codec::from_content_type(Some("application/ogg")), None);
        assert_eq!(Codec::from_content_type(None), None);
    }
}

#[cfg(test)]
mod file_playback_tests {
    /// Finding: record_file wrote packet 0 before applying `from`, so the
    /// "measurable proof" WAV always opened with a blip of 0:00 audio. The
    /// proof: record the back half of a two-second file and measure that the
    /// output holds about one second — not two, and not one-plus-a-head.
    #[test]
    fn record_file_starts_at_the_seek_not_at_zero() {
        const RATE: u32 = 44_100;
        let n = (RATE * 2) as usize;
        let mut pcm = Vec::with_capacity(n * 2);
        for i in 0..n {
            let v = (i as f64 / RATE as f64 * 440.0 * std::f64::consts::TAU).sin();
            pcm.extend_from_slice(&((v * 0.5 * i16::MAX as f64) as i16).to_le_bytes());
        }
        let mut wav = Vec::with_capacity(44 + pcm.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&RATE.to_le_bytes());
        wav.extend_from_slice(&(RATE * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        wav.extend_from_slice(&pcm);

        let dir = std::env::temp_dir();
        let src = dir.join(format!("pulse-rec-src-{}.wav", std::process::id()));
        let out = dir.join(format!("pulse-rec-out-{}.wav", std::process::id()));
        std::fs::write(&src, wav).unwrap();

        super::record_file(&src, &out, Some(1.0), std::time::Duration::from_secs(10)).unwrap();

        // Parse the float WAV rodio writes: find the data chunk, count frames.
        let bytes = std::fs::read(&out).unwrap();
        let mut i = 12usize;
        let mut data_len = 0usize;
        let mut rate = 0u32;
        while i + 8 <= bytes.len() {
            let id = &bytes[i..i + 4];
            let size = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().unwrap()) as usize;
            if id == b"fmt " {
                rate = u32::from_le_bytes(bytes[i + 12..i + 16].try_into().unwrap());
            }
            if id == b"data" {
                data_len = size;
            }
            i += 8 + size + (size & 1);
        }
        let seconds = data_len as f64 / 4.0 / rate as f64;
        assert!(
            (0.8..=1.2).contains(&seconds),
            "wanted about the 1.0s remainder, recorded {seconds:.2}s"
        );

        let _ = std::fs::remove_file(&src);
        let _ = std::fs::remove_file(&out);
    }
}
