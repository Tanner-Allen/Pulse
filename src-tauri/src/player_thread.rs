//! The player lives on its own thread and is spoken to by message.
//!
//! Not an architectural preference: the audio sink owns a platform stream that
//! is not `Send` on Windows, so it cannot sit in shared application state.
//! Giving it a thread and a channel is the honest way to hold it, and it also
//! means a slow connect — measured at up to fifteen seconds for a dead station
//! — never blocks the UI thread.

use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;

/// Everything the interface needs to draw the transport, and nothing else.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayerState {
    /// `idle` · `connecting` · `playing` · `stalled` · `error`
    pub status: String,
    pub station_id: Option<i64>,
    pub station_name: Option<String>,
    pub country_code: Option<String>,
    pub codec: Option<String>,
    pub bitrate: Option<u32>,
    /// Seconds since playback of this station began.
    pub elapsed_secs: u64,
    pub volume: f32,
    pub artist: Option<String>,
    pub track: Option<String>,
    /// The raw title, kept for the case where it would not split.
    pub title: Option<String>,
    pub error: Option<String>,
    /// Set when a local file is playing; radio leaves it empty.
    pub file_path: Option<String>,
    /// File position. Radio has elapsed time instead — a broadcast has no
    /// inside to be at a position in.
    pub position_secs: f64,
    pub duration_secs: Option<f64>,
    /// The EQ as the interface should draw it. One EQ for radio and files.
    pub eq_gains: Vec<f32>,
    pub eq_enabled: bool,
    /// The output device audio is actually leaving through; `None` is the
    /// system default. Actual, not requested — a vanished device falls back
    /// and this says so.
    pub device: Option<String>,
    /// Radio only: fill of the decode-ahead buffer, 0.0..=1.0. A file reads
    /// from disk and has no network to be ahead of.
    pub buffer_fill: Option<f32>,
    /// Whether this session has already been written to the listening
    /// history. Not sent to the interface: it exists so that stopping, then
    /// quitting, does not count one sitting twice.
    #[serde(skip)]
    counted: bool,
}

impl PlayerState {
    fn idle(volume: f32) -> Self {
        Self {
            status: "idle".into(),
            volume,
            eq_gains: vec![0.0; 10],
            ..Default::default()
        }
    }

    fn idle_keeping_eq(volume: f32, gains: &[f32; 10], enabled: bool) -> Self {
        let mut s = Self::idle(volume);
        s.eq_gains = gains.to_vec();
        s.eq_enabled = enabled;
        s
    }
}

pub enum Command {
    Play {
        station_id: i64,
        name: String,
        country_code: Option<String>,
        url: String,
    },
    PlayFile {
        path: std::path::PathBuf,
        /// The list this file was picked from, so the player can keep going.
        /// Empty means a one-off (a dropped file has no playlist behind it).
        queue: Vec<std::path::PathBuf>,
    },
    /// Move within the file queue. Radio has its own next/previous, which is
    /// station history — a playlist is an order, and the two are not the same.
    NextFile,
    PrevFile,
    /// Files only; radio ignores it — a broadcast has nowhere to seek to.
    Seek(f64),
    /// Files only, for the same reason: a paused broadcast is just a stopped
    /// one that keeps a socket open.
    SetPaused(bool),
    Stop,
    SetVolume(f32),
    /// Route audio to this output device from now on; `None` = default.
    /// Takes effect immediately: whatever is playing restarts on the new
    /// device (a file keeps its position, a station re-dials).
    SetDevice(Option<String>),
    SetEqGain {
        band: usize,
        db: f32,
    },
    SetEqEnabled(bool),
}

#[derive(Clone)]
pub struct PlayerHandle {
    commands: Sender<Command>,
    state: Arc<Mutex<PlayerState>>,
}

impl PlayerHandle {
    pub fn spawn() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let state = Arc::new(Mutex::new(PlayerState::idle(0.7)));
        {
            let state = Arc::clone(&state);
            std::thread::Builder::new()
                .name("pulse-player".into())
                .spawn(move || run(rx, state))
                .expect("spawn player thread");
        }
        Self {
            commands: tx,
            state,
        }
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn snapshot(&self) -> PlayerState {
        self.state.lock().expect("player state").clone()
    }

    /// Claim the current sitting for the listening history, once.
    ///
    /// Must be called *before* the Play or Stop that ends the session, since
    /// both reset the state. Returns `None` when nothing is playing or the
    /// session has already been claimed.
    pub fn take_session(&self) -> Option<(i64, i64)> {
        let mut state = self.state.lock().expect("player state");
        if state.counted {
            return None;
        }
        let station_id = state.station_id?;
        state.counted = true;
        Some((station_id, state.elapsed_secs as i64))
    }
}

fn set(state: &Arc<Mutex<PlayerState>>, f: impl FnOnce(&mut PlayerState)) {
    f(&mut state.lock().expect("player state"));
}

/// How many times a dropped stream is re-dialled before the transport gives
/// up and says so.
///
/// The first attempt is immediate -- most drops are a blip and the listener
/// should not hear a gap they could have avoided -- and each failure after
/// that doubles the wait: 2s, 4s, 8s, 16s. Five attempts is about half a
/// minute of patience: long enough for a router hiccup or a server restart,
/// short enough that a station which is genuinely gone stops pretending.
const RECONNECT_TRIES: u32 = 5;

fn reconnect_delay(attempt: u32) -> Duration {
    Duration::from_secs(1u64 << attempt.min(4))
}

/// What is currently making sound. One slot: starting either kind stops the
/// other, because there is one pair of speakers.
enum Active {
    Radio(pulse_core::Playback),
    File(pulse_core::FilePlayback),
}

impl Active {
    fn eq(&self) -> &Arc<pulse_core::EqHandle> {
        match self {
            Active::Radio(p) => &p.eq,
            Active::File(p) => &p.eq,
        }
    }

    fn set_volume(&self, v: f32) {
        match self {
            Active::Radio(p) => p.set_volume(v),
            Active::File(p) => p.set_volume(v),
        }
    }
}

/// Where a next/previous press lands, or `None` at either end.
///
/// A playlist ends rather than wrapping, and saturating at zero would restart
/// the first track on every Previous press — which reads as a stuck button
/// rather than as the head of a list.
fn step_to(pos: usize, len: usize, forward: bool) -> Option<usize> {
    if forward {
        pos.checked_add(1).filter(|i| *i < len)
    } else {
        pos.checked_sub(1)
    }
}

/// Start one file and publish its tags. Shared by an explicit play, by the
/// auto-advance when a track ends, and by next/previous — one code path, so a
/// song started by finishing the one before it is started exactly the same
/// way as a song someone clicked.
fn start_file(
    path: &std::path::Path,
    state: &Arc<Mutex<PlayerState>>,
    volume: f32,
    gains: &[f32; 10],
    enabled: bool,
    device: Option<&str>,
) -> Option<Active> {
    set(state, |s| {
        *s = PlayerState::idle_keeping_eq(volume, gains, enabled);
        s.status = "connecting".into();
        s.file_path = Some(path.display().to_string());
    });
    match pulse_core::play_file(path, device) {
        Ok(new) => {
            new.set_volume(volume);
            let active = Active::File(new);
            apply_eq(&active, gains, enabled);
            let Active::File(p) = &active else { unreachable!() };
            set(state, |s| {
                s.status = "playing".into();
                s.artist = p.tags.artist.clone();
                s.track = p.tags.title.clone();
                s.title = Some(
                    path.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string()),
                );
                s.duration_secs = p.tags.duration_secs;
            });
            Some(active)
        }
        Err(e) => {
            set(state, |s| {
                s.status = "error".into();
                s.error = Some(e.to_string());
            });
            None
        }
    }
}

/// Push the thread's remembered EQ onto a playback's handle. Each playback
/// creates a fresh flat handle, and the listener's settings must outlive any
/// one station or song — the EQ belongs to the room, not to the track.
fn apply_eq(active: &Active, gains: &[f32; 10], enabled: bool) {
    let eq = active.eq();
    for (band, db) in gains.iter().enumerate() {
        eq.set_gain_db(band, *db);
    }
    eq.set_enabled(enabled);
}

fn run(commands: Receiver<Command>, state: Arc<Mutex<PlayerState>>) {
    let mut playback: Option<Active> = None;
    let mut started = std::time::Instant::now();
    let mut volume = 0.7f32;
    let mut device: Option<String> = None;
    let mut eq_gains = [0.0f32; 10];
    let mut eq_enabled = false;
    // When a file's decoder finishes, the sink still holds its final moments;
    // cutting on `finished()` would clip the end of every song.
    let mut file_done_at: Option<std::time::Instant> = None;
    // The playlist behind the playing file, and where in it we are. Held here
    // rather than in the UI so that navigating away from the Music section --
    // or closing the panel it was started from -- does not end the album.
    let mut file_queue: Vec<std::path::PathBuf> = Vec::new();
    let mut queue_pos = 0usize;
    // The URL on air, and the schedule for getting it back if it drops. Only
    // the URL: the station's id and name are already in the published state
    // and are not cleared by a drop, so keeping a second copy of them would be
    // two places to be wrong about which station is playing.
    //
    // A deadline rather than a sleep, because the thread has to keep reading
    // its command channel while it waits -- a slept backoff would ignore Stop
    // for up to sixteen seconds.
    let mut dialled: Option<String> = None;
    let mut retry_at: Option<std::time::Instant> = None;
    let mut attempt = 0u32;

    loop {
        // Short poll so now-playing changes surface promptly without spinning.
        match commands.recv_timeout(Duration::from_millis(200)) {
            Ok(Command::Stop) => {
                playback = None;
                file_done_at = None;
                file_queue.clear();
                queue_pos = 0;
                // A stop is a decision, not a drop: stop trying to get it back.
                dialled = None;
                retry_at = None;
                set(&state, |s| {
                    *s = PlayerState::idle_keeping_eq(volume, &eq_gains, eq_enabled)
                });
            }
            Ok(Command::SetPaused(paused)) => {
                if let Some(Active::File(p)) = &playback {
                    p.set_paused(paused);
                    set(&state, |s| {
                        s.status = if paused { "paused" } else { "playing" }.into()
                    });
                }
            }
            Ok(Command::Seek(seconds)) => {
                if let Some(Active::File(p)) = &playback {
                    p.seek(seconds.max(0.0));
                    file_done_at = None;
                }
            }
            Ok(Command::SetEqGain { band, db }) => {
                if band < 10 {
                    eq_gains[band] =
                        db.clamp(-pulse_core::EQ_GAIN_RANGE_DB, pulse_core::EQ_GAIN_RANGE_DB);
                    if let Some(active) = &playback {
                        apply_eq(active, &eq_gains, eq_enabled);
                    }
                    set(&state, |s| s.eq_gains = eq_gains.to_vec());
                }
            }
            Ok(Command::SetEqEnabled(on)) => {
                eq_enabled = on;
                if let Some(active) = &playback {
                    apply_eq(active, &eq_gains, eq_enabled);
                }
                set(&state, |s| s.eq_enabled = on);
            }
            Ok(Command::PlayFile { path, queue }) => {
                // A file takes the speakers; the station is no longer on air
                // and must not come back underneath it.
                dialled = None;
                retry_at = None;
                // Silence the current sound BEFORE opening the next file.
                // `playback = start_file(..)` alone would evaluate the new
                // playback first and drop the old one after, so two sinks
                // would briefly overlap. Not a dead store.
                drop(playback.take());
                file_done_at = None;
                // The clicked file decides the position, not the caller's
                // index: the list can be re-sorted between render and click.
                queue_pos = queue.iter().position(|p| *p == path).unwrap_or(0);
                file_queue = if queue.is_empty() { vec![path.clone()] } else { queue };
                playback = start_file(&path, &state, volume, &eq_gains, eq_enabled, device.as_deref());
            }
            Ok(step @ (Command::NextFile | Command::PrevFile)) => {
                let forward = matches!(step, Command::NextFile);
                let target = step_to(queue_pos, file_queue.len(), forward);
                // Keep going the way the listener asked until something
                // actually plays; parking on a dead track would make the
                // button look broken.
                let mut at = target;
                drop(playback.take()); // as above: stop, then start
                while let Some(i) = at {
                    file_done_at = None;
                    queue_pos = i;
                    let path = file_queue[i].clone();
                    playback = start_file(&path, &state, volume, &eq_gains, eq_enabled, device.as_deref());
                    if playback.is_some() {
                        break;
                    }
                    at = step_to(i, file_queue.len(), forward);
                }
            }
            Ok(Command::SetDevice(name)) => {
                device = name;
                // The point of picking a device is hearing the change now.
                // Restart what is playing on the new sink; a file keeps its
                // place, a station re-dials through the retry machinery so
                // Stop keeps working while it connects.
                match playback.take() {
                    Some(Active::File(p)) => {
                        let position = p.position_secs();
                        drop(p);
                        let path = file_queue.get(queue_pos).cloned();
                        if let Some(path) = path {
                            playback = start_file(
                                &path, &state, volume, &eq_gains, eq_enabled, device.as_deref(),
                            );
                            if let Some(Active::File(p)) = &playback {
                                p.seek(position);
                            }
                        }
                    }
                    Some(Active::Radio(_)) => {
                        if dialled.is_some() {
                            set(&state, |s| s.status = "connecting".into());
                            retry_at = Some(std::time::Instant::now());
                            attempt = 0;
                        }
                    }
                    None => {}
                }
                set(&state, |s| s.device = device.clone());
            }
            Ok(Command::SetVolume(v)) => {
                volume = v.clamp(0.0, 1.0);
                if let Some(active) = &playback {
                    active.set_volume(volume);
                }
                set(&state, |s| s.volume = volume);
            }
            Ok(Command::Play {
                station_id,
                name,
                country_code,
                url,
            }) => {
                playback = None; // stop the previous station before dialling
                file_done_at = None;
                // Tuning a station abandons the playlist: one pair of speakers,
                // and a queue that resumed after the radio would be a surprise.
                file_queue.clear();
                queue_pos = 0;
                dialled = Some(url.clone());
                retry_at = None;
                attempt = 0;
                set(&state, |s| {
                    *s = PlayerState::idle_keeping_eq(volume, &eq_gains, eq_enabled);
                    s.status = "connecting".into();
                    s.station_id = Some(station_id);
                    s.station_name = Some(name.clone());
                    s.country_code = country_code.clone();
                });

                match connect(&url, volume, device.as_deref()) {
                    Ok(new) => {
                        started = std::time::Instant::now();
                        set(&state, |s| {
                            s.status = "playing".into();
                            s.codec = new.info.content_type.clone();
                            s.bitrate = new.info.bitrate;
                            s.elapsed_secs = 0;
                        });
                        let active = Active::Radio(new);
                        apply_eq(&active, &eq_gains, eq_enabled);
                        playback = Some(active);
                    }
                    Err(e) => {
                        set(&state, |s| {
                            s.status = "error".into();
                            s.error = Some(e);
                        });
                    }
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }

        // Time to try the station again? Checked on the ordinary 200 ms tick
        // so commands keep being served while the backoff runs.
        if let (Some(at), Some(url)) = (retry_at, dialled.clone()) {
            if std::time::Instant::now() >= at {
                retry_at = None;
                attempt += 1;
                set(&state, |s| s.status = "connecting".into());
                match connect(&url, volume, device.as_deref()) {
                    Ok(new) => {
                        started = std::time::Instant::now();
                        set(&state, |s| {
                            s.status = "playing".into();
                            s.codec = new.info.content_type.clone();
                            s.bitrate = new.info.bitrate;
                            s.elapsed_secs = 0;
                            s.error = None;
                        });
                        let active = Active::Radio(new);
                        apply_eq(&active, &eq_gains, eq_enabled);
                        playback = Some(active);
                        attempt = 0;
                    }
                    Err(e) => {
                        if attempt < RECONNECT_TRIES {
                            set(&state, |s| s.status = "stalled".into());
                            retry_at = Some(
                                std::time::Instant::now() + reconnect_delay(attempt),
                            );
                        } else {
                            // Out of patience. Say so plainly rather than
                            // sitting on "stalled" forever, which would be the
                            // same lie in a quieter voice.
                            set(&state, |s| {
                                s.status = "error".into();
                                s.error = Some(e);
                            });
                            dialled = None;
                        }
                    }
                }
            }
        }

        match &playback {
            Some(Active::Radio(p)) => {
                for np in p.drain_events() {
                    set(&state, |s| {
                        s.artist = np.artist.clone();
                        s.track = np.track.clone();
                        s.title = Some(np.title.clone());
                    });
                }
                set(&state, |s| {
                    if s.status == "playing" {
                        s.elapsed_secs = started.elapsed().as_secs();
                    }
                    s.buffer_fill = Some(p.buffer_fill());
                    s.device = p.device().map(str::to_string);
                });
                // The far end went away. Until this existed the transport went
                // on reporting "playing", with the elapsed timer climbing over
                // silence -- the interface stating something it had no reason
                // to believe.
                if p.ended() {
                    playback = None;
                    set(&state, |s| s.status = "stalled".into());
                    if dialled.is_some() {
                        retry_at = Some(std::time::Instant::now());
                    }
                }
            }
            Some(Active::File(p)) => {
                set(&state, |s| {
                    if s.status == "playing" {
                        s.position_secs = p.position_secs();
                    }
                });
                // A paused file is not a finished one: the decoder stops
                // against the bounded channel and `finished` stays false,
                // but never re-enter the drain path while held.
                if p.finished() && !p.is_paused() {
                    // Let the sink drain its buffered tail before going idle,
                    // or the last half-second of every song is clipped.
                    let done = *file_done_at.get_or_insert_with(std::time::Instant::now);
                    if done.elapsed() > Duration::from_millis(1200) {
                        playback = None;
                        file_done_at = None;
                        // A playlist plays on. Only the last track goes idle
                        // — and a track that will not open is skipped rather
                        // than ending the album: the archive is re-synced
                        // between scans, so one renamed or deleted file
                        // otherwise silences every track after it.
                        loop {
                            match file_queue.get(queue_pos + 1).cloned() {
                                Some(next) => {
                                    queue_pos += 1;
                                    playback = start_file(
                                        &next, &state, volume, &eq_gains, eq_enabled,
                                        device.as_deref(),
                                    );
                                    if playback.is_some() {
                                        break;
                                    }
                                }
                                None => {
                                    set(&state, |s| {
                                        *s = PlayerState::idle_keeping_eq(
                                            volume, &eq_gains, eq_enabled,
                                        )
                                    });
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            None => {}
        }
    }
}

fn connect(url: &str, volume: f32, device: Option<&str>) -> Result<pulse_core::Playback, String> {
    // No overall budget: a station that plays should keep playing. The stream
    // reader stops when the Playback is dropped.
    let client = pulse_core::stream_client(None).map_err(|e| e.to_string())?;
    let stream = pulse_core::IcyStream::connect(&client, url).map_err(|e| e.to_string())?;
    let playback = pulse_core::play(stream, device).map_err(|e| e.to_string())?;
    playback.set_volume(volume);
    Ok(playback)
}

#[cfg(test)]
mod tests {
    use super::{reconnect_delay, step_to, RECONNECT_TRIES};

    /// The schedule a listener actually experiences when a station drops.
    /// Worth pinning because both ends are wrong in opposite ways: too eager
    /// hammers a server that is already struggling, too patient leaves the
    /// transport sitting on "stalled" while the listener waits for sound.
    #[test]
    fn reconnect_backs_off_and_gives_up() {
        // Attempt 1 fails -> wait 2s, then 4, 8, 16. (The very first retry is
        // immediate and does not consult this function.)
        let waits: Vec<u64> = (1..RECONNECT_TRIES)
            .map(|a| reconnect_delay(a).as_secs())
            .collect();
        assert_eq!(waits, vec![2, 4, 8, 16]);

        // Half a minute of patience in total, and the doubling is capped so a
        // higher RECONNECT_TRIES could never wait for minutes.
        assert_eq!(waits.iter().sum::<u64>(), 30);
        assert_eq!(reconnect_delay(9).as_secs(), 16, "the wait is capped");
    }

    /// The ends of a playlist are where a transport button goes wrong, and
    /// the failure is quiet: a wrap looks like a feature and a saturating
    /// Previous looks like a dead button.
    #[test]
    fn stepping_stops_at_both_ends() {
        // Mid-playlist moves both ways.
        assert_eq!(step_to(2, 5, true), Some(3));
        assert_eq!(step_to(2, 5, false), Some(1));
        // The last track has no next: a playlist ends, it does not wrap.
        assert_eq!(step_to(4, 5, true), None);
        // The first has no previous, rather than restarting itself.
        assert_eq!(step_to(0, 5, false), None);
        // A file played on its own -- a dropped song -- goes nowhere.
        assert_eq!(step_to(0, 1, true), None);
        // And an empty queue cannot be stepped even from zero.
        assert_eq!(step_to(0, 0, true), None);
    }
}
