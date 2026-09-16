//! The last thing before the speakers.
//!
//! Decoded audio is not bounded by ±1.0. A loud master routinely reconstructs
//! above full scale once it is float — Pulse measured **1.105** on an ordinary
//! MP3 — and the ten-band EQ can add another 12 dB on top of that. Without
//! something here, the EQ is a control that makes music worse the moment it is
//! used for the thing people use it for.
//!
//! What this is: a peak limiter with a fast attack, a slow release, and a
//! frame-wide backstop that makes the ceiling a guarantee rather than a
//! target. What it is not: a mastering limiter. There is no lookahead, so the
//! first transient of a burst is caught by the backstop rather than by the
//! envelope — which is a fraction of a decibel of extra attenuation for about
//! a millisecond. That trade is deliberate: lookahead costs latency on a live
//! stream, and the audible difference on a transient that short is nothing
//! next to the clipping it replaces.

/// Where the loudest sample is allowed to land. Below 1.0 on purpose: the
/// sink and any downstream resampler get a little room, and a converter that
/// rings slightly past its input does not land on the rail.
pub const CEILING: f32 = 0.98;

/// How fast the gain comes down onto a peak, and how slowly it lets go.
/// 1 ms catches a transient inside a couple of samples at any real rate;
/// 120 ms is long enough that the gain does not move within a bass cycle,
/// which is what makes a limiter audible as pumping.
const ATTACK_MS: f32 = 1.0;
const RELEASE_MS: f32 = 120.0;

/// One-pole coefficient for a time constant in milliseconds.
fn coefficient(rate: f32, ms: f32) -> f32 {
    if rate <= 0.0 || ms <= 0.0 {
        return 1.0;
    }
    1.0 - (-1.0 / (rate * ms / 1000.0)).exp()
}

/// Peak limiting over interleaved frames, with the gain **linked across
/// channels**: one gain per frame, applied to every sample in it. Ducking a
/// loud left channel on its own would move the stereo image every time the
/// music got loud, which is a worse artefact than the one being fixed.
pub struct LimiterSource<S> {
    inner: S,
    rate: u32,
    channels: u16,
    attack: f32,
    release: f32,
    /// Current gain, 1.0 = untouched. Never rises above 1.0: this attenuates
    /// and never makes anything louder.
    gain: f32,
    /// The frame being handed out, already scaled.
    frame: Vec<f32>,
    /// How much of `frame` has been consumed.
    at: usize,
    /// Set once the source ends, so the tail drains rather than looping.
    done: bool,
}

impl<S: rodio::Source> LimiterSource<S> {
    pub fn new(inner: S) -> Self {
        let rate = inner.sample_rate().get();
        let channels = inner.channels().get().max(1);
        Self {
            attack: coefficient(rate as f32, ATTACK_MS),
            release: coefficient(rate as f32, RELEASE_MS),
            rate,
            channels,
            inner,
            gain: 1.0,
            frame: Vec::with_capacity(8),
            at: 0,
            done: false,
        }
    }

    /// Track a format change the same way the EQ does — a rate change makes
    /// the old coefficients wrong, not merely stale.
    fn retune(&mut self) {
        let rate = self.inner.sample_rate().get();
        let channels = self.inner.channels().get().max(1);
        if rate != self.rate {
            self.rate = rate;
            self.attack = coefficient(rate as f32, ATTACK_MS);
            self.release = coefficient(rate as f32, RELEASE_MS);
        }
        self.channels = channels;
    }

    /// Pull one frame, decide one gain for it, and scale it.
    fn fill(&mut self) -> bool {
        self.retune();
        self.frame.clear();
        for _ in 0..self.channels {
            match self.inner.next() {
                Some(s) => self.frame.push(s),
                // A partial frame at the end of a stream is still audio; hand
                // back what there is rather than discarding it.
                None => break,
            }
        }
        if self.frame.is_empty() {
            self.done = true;
            return false;
        }

        let peak = self.frame.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        // The gain that would put this frame exactly on the ceiling. Above the
        // ceiling this is < 1; below it there is nothing to do.
        let target = if peak > CEILING { CEILING / peak } else { 1.0 };
        let coef = if target < self.gain {
            self.attack
        } else {
            self.release
        };
        self.gain += (target - self.gain) * coef;
        // Guard against a NaN or infinity arriving from a broken decoder and
        // poisoning the envelope for the rest of the session.
        if !self.gain.is_finite() {
            self.gain = 1.0;
        }
        let mut g = self.gain.min(1.0);
        // With no lookahead the first transient of a burst arrives before the
        // envelope has moved, so something has to make the ceiling a
        // guarantee rather than a target. It must NOT be a per-sample clamp:
        // that flattens whichever channel is over while leaving the other
        // one alone, which swings the stereo image exactly the way the linked
        // envelope above exists to prevent. Measured at 8.87 on a 10:1 pair.
        // Taking the shortfall as one more frame-wide scale keeps both
        // channels in proportion and still lands on the ceiling.
        if peak > 0.0 && peak * g > CEILING {
            g = CEILING / peak;
        }
        for s in &mut self.frame {
            *s *= g;
        }
        self.at = 0;
        true
    }
}

impl<S: Iterator<Item = f32> + rodio::Source> Iterator for LimiterSource<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if self.at >= self.frame.len() && (self.done || !self.fill()) {
            return None;
        }
        let s = self.frame[self.at];
        self.at += 1;
        Some(s)
    }
}

impl<S: Iterator<Item = f32> + rodio::Source> rodio::Source for LimiterSource<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        self.inner.total_duration()
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    /// A source of literal interleaved samples, so a test can state exactly
    /// what enters the limiter.
    struct Fixed {
        samples: std::vec::IntoIter<f32>,
        channels: u16,
        rate: u32,
    }

    impl Fixed {
        fn stereo(samples: Vec<f32>) -> Self {
            Self {
                samples: samples.into_iter(),
                channels: 2,
                rate: 48_000,
            }
        }
    }

    impl Iterator for Fixed {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            self.samples.next()
        }
    }

    impl rodio::Source for Fixed {
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn channels(&self) -> rodio::ChannelCount {
            rodio::ChannelCount::new(self.channels).unwrap()
        }
        fn sample_rate(&self) -> rodio::SampleRate {
            rodio::SampleRate::new(self.rate).unwrap()
        }
        fn total_duration(&self) -> Option<std::time::Duration> {
            None
        }
    }

    fn run(samples: Vec<f32>) -> Vec<f32> {
        LimiterSource::new(Fixed::stereo(samples)).collect()
    }

    /// The limiter must be inaudible on material that never approaches the
    /// ceiling — which is nearly everything. A limiter that colours quiet
    /// music is worse than the clipping it prevents.
    #[test]
    fn quiet_audio_passes_through_untouched() {
        let input: Vec<f32> = (0..2000)
            .map(|i| 0.5 * (i as f32 * 0.05).sin())
            .collect();
        let out = run(input.clone());
        assert_eq!(out.len(), input.len());
        for (i, (a, b)) in input.iter().zip(&out).enumerate() {
            assert_eq!(a, b, "sample {i} was altered below the ceiling");
        }
    }

    /// The actual promise: nothing leaves above the ceiling. This is the
    /// 1.105-peak MP3 case that made the limiter necessary.
    #[test]
    fn nothing_escapes_above_the_ceiling() {
        let input: Vec<f32> = (0..4000)
            .map(|i| 1.105 * (i as f32 * 0.05).sin())
            .collect();
        let out = run(input);
        let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(
            peak <= CEILING + 1e-6,
            "peak {peak} exceeded the ceiling {CEILING}"
        );
    }

    /// One gain per frame, both channels. An unlinked limiter would pull the
    /// loud channel down on its own and swing the image toward the quiet one.
    #[test]
    fn the_stereo_image_does_not_move() {
        // Left is way over, right is quiet; the ratio between them must
        // survive whatever the limiter does to the level.
        let input: Vec<f32> = (0..1200).flat_map(|_| [2.0f32, 0.2f32]).collect();
        let out = run(input);
        // Skip the attack, where the gain is still moving toward its target;
        // ATTACK_MS is a time constant too, so 100 frames is ~87% of the way,
        // not there.
        for frame in out.chunks(2).skip(600) {
            let ratio = frame[0] / frame[1];
            assert!(
                (ratio - 10.0).abs() < 1e-3,
                "channel ratio drifted to {ratio}, expected 10"
            );
        }
    }

    /// Gain has to come back, or one loud moment quietly ducks the rest of
    /// the song.
    #[test]
    fn gain_recovers_after_a_loud_passage() {
        let mut input: Vec<f32> = vec![2.0; 200]; // hammer it
        // Stereo, so this is two seconds of frames at 48 kHz. RELEASE_MS is a
        // time constant, not a deadline: after n frames the gain is still
        // exp(-n/(rate*tau)) of the way from where it started, so a tolerance
        // has to be quoted against a duration. The first version of this test
        // asserted 0.1% after half a second, which the physics does not allow
        // — the limiter was right and the assertion was wrong.
        input.extend(std::iter::repeat_n(0.3f32, 192_000));
        let out = run(input);
        let tail = &out[out.len() - 200..];
        for (i, s) in tail.iter().enumerate() {
            assert!(
                (s - 0.3).abs() < 0.003,
                "tail sample {i} is {s}, expected the gain back near unity"
            );
        }
        // And it recovers monotonically — no oscillation on the way back.
        let early = out[out.len() - 40_000];
        let late = out[out.len() - 2];
        assert!(late >= early, "gain went backwards: {early} then {late}");
    }

    /// A decoder handing out NaN must not poison every sample after it.
    #[test]
    fn a_broken_sample_does_not_poison_the_envelope() {
        let mut input = vec![f32::NAN, f32::NAN];
        input.extend(std::iter::repeat_n(0.4f32, 2000));
        let out = run(input);
        let tail = &out[out.len() - 100..];
        assert!(
            tail.iter().all(|s| s.is_finite()),
            "the envelope stayed poisoned after a NaN"
        );
    }

    /// A partial frame at the end of a stream is audio too.
    #[test]
    fn a_trailing_partial_frame_survives() {
        let out = run(vec![0.1, 0.2, 0.3]);
        assert_eq!(out.len(), 3, "the odd last sample was dropped");
    }
}
