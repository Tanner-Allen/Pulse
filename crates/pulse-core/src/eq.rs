//! A 10-band graphic equalizer in the sample path.
//!
//! RBJ-cookbook peaking biquads — the same math Vesper's DSP already proved —
//! hand-rolled because the coefficients are forty lines and a DSP dependency
//! would be a crate for a formula. One filter bank per channel; parameters
//! cross from the UI thread as atomics, so changing a slider never locks the
//! audio thread.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

/// ISO centre frequencies, in Hz — the layout every graphic EQ shares.
pub const EQ_BANDS: [f32; 10] = [
    31.5, 63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

/// Fixed bandwidth for all bands. Q ≈ 1.1 makes adjacent ISO bands meet near
/// their -3 dB points, which is what makes a graphic EQ feel continuous.
const BAND_Q: f32 = 1.1;

/// Gains are clamped here, matching what the sliders will offer.
pub const EQ_GAIN_RANGE_DB: f32 = 12.0;

/// Shared EQ state: the UI writes, the audio path reads.
///
/// Gains are f32 bits in AtomicU32 — atomics carry the values across threads
/// without a lock, and the audio thread polls an epoch counter to know when
/// to rebuild coefficients rather than comparing ten floats every sample.
pub struct EqHandle {
    gains_db: [AtomicU32; 10],
    enabled: AtomicBool,
    epoch: AtomicU32,
}

impl Default for EqHandle {
    fn default() -> Self {
        Self {
            gains_db: std::array::from_fn(|_| AtomicU32::new(0f32.to_bits())),
            enabled: AtomicBool::new(false),
            epoch: AtomicU32::new(0),
        }
    }
}

impl EqHandle {
    pub fn set_gain_db(&self, band: usize, db: f32) {
        if let Some(slot) = self.gains_db.get(band) {
            slot.store(
                db.clamp(-EQ_GAIN_RANGE_DB, EQ_GAIN_RANGE_DB).to_bits(),
                Ordering::Relaxed,
            );
            self.epoch.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Bypass is a real state: disabled means the samples are untouched, not
    /// filtered through ten unity biquads.
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
        self.epoch.fetch_add(1, Ordering::Relaxed);
    }

    pub fn gains_db(&self) -> [f32; 10] {
        std::array::from_fn(|i| f32::from_bits(self.gains_db[i].load(Ordering::Relaxed)))
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    fn epoch(&self) -> u32 {
        self.epoch.load(Ordering::Relaxed)
    }
}

/// One second-order section, transposed direct form II.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    /// RBJ cookbook peaking EQ. At 0 dB the coefficients collapse to
    /// identity, so a flat band is exactly a wire.
    fn peaking(rate: f32, f0: f32, q: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = std::f32::consts::TAU * (f0 / rate).min(0.49);
        let alpha = w0.sin() / (2.0 * q);
        let (cos_w0, a0) = (w0.cos(), 1.0 + alpha / a);
        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: -2.0 * cos_w0 / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: -2.0 * cos_w0 / a0,
            a2: (1.0 - alpha / a) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// The sample-path wrapper: any `f32` source goes in, equalized audio comes
/// out. Sits between the decoder and the sink for radio and files alike.
pub struct EqSource<S> {
    inner: S,
    handle: Arc<EqHandle>,
    /// One bank of ten biquads per channel.
    banks: Vec<[Biquad; 10]>,
    enabled: bool,
    rate: u32,
    channels: u16,
    chan: usize,
    seen_epoch: u32,
    /// Samples until the next epoch/format poll. Polling atomics every sample
    /// is measurable waste; every 512 samples is ~11 ms of slider latency.
    countdown: u16,
}

impl<S: rodio::Source> EqSource<S> {
    pub fn new(inner: S, handle: Arc<EqHandle>) -> Self {
        let mut this = Self {
            rate: inner.sample_rate().get(),
            channels: inner.channels().get(),
            inner,
            handle,
            banks: Vec::new(),
            enabled: false,
            chan: 0,
            seen_epoch: u32::MAX,
            countdown: 0,
        };
        this.rebuild();
        this
    }

    fn rebuild(&mut self) {
        self.seen_epoch = self.handle.epoch();
        self.enabled = self.handle.enabled();
        let gains = self.handle.gains_db();
        let bank: [Biquad; 10] = std::array::from_fn(|i| {
            Biquad::peaking(self.rate as f32, EQ_BANDS[i], BAND_Q, gains[i])
        });
        // Rebuilding drops filter state. That is correct on a format change
        // (stale state in a new sample rate is garbage), and inaudible on a
        // slider move at these gains — a click would need state and
        // coefficients to disagree wildly.
        self.banks = (0..self.channels.max(1)).map(|_| bank).collect();
    }

    fn poll(&mut self) {
        let rate = self.inner.sample_rate().get();
        let channels = self.inner.channels().get();
        if rate != self.rate || channels != self.channels {
            self.rate = rate;
            self.channels = channels;
            self.chan = 0;
            self.rebuild();
        } else if self.handle.epoch() != self.seen_epoch {
            self.rebuild();
        }
    }
}

impl<S: Iterator<Item = f32> + rodio::Source> Iterator for EqSource<S> {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if self.countdown == 0 {
            self.countdown = 512;
            self.poll();
        }
        self.countdown -= 1;
        let x = self.inner.next()?;
        if !self.enabled {
            return Some(x);
        }
        let idx = self.chan;
        self.chan = (self.chan + 1) % self.banks.len();
        Some(self.banks[idx].iter_mut().fold(x, |s, f| f.process(s)))
    }
}

impl<S: Iterator<Item = f32> + rodio::Source> rodio::Source for EqSource<S> {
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

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    /// Run one second of a sine through a single bank and report gain in dB.
    fn measure_band_gain(freq: f32, band: usize, gain_db: f32) -> f32 {
        const RATE: f32 = 44_100.0;
        let mut bank: [Biquad; 10] = std::array::from_fn(|i| {
            Biquad::peaking(
                RATE,
                EQ_BANDS[i],
                BAND_Q,
                if i == band { gain_db } else { 0.0 },
            )
        });
        let input: Vec<f32> = (0..RATE as usize)
            .map(|i| (i as f32 / RATE * freq * std::f32::consts::TAU).sin() * 0.5)
            .collect();
        let output: Vec<f32> = input
            .iter()
            .map(|&x| bank.iter_mut().fold(x, |s, f| f.process(s)))
            .collect();
        // Skip the first tenth: filter settling is not steady-state response.
        let skip = input.len() / 10;
        20.0 * (rms(&output[skip..]) / rms(&input[skip..])).log10()
    }

    #[test]
    fn a_boosted_band_boosts_its_own_frequency_by_the_designed_amount() {
        // 1 kHz is band 5; +6 dB there must measure as +6 dB at 1 kHz.
        let measured = measure_band_gain(1000.0, 5, 6.0);
        assert!(
            (measured - 6.0).abs() < 0.3,
            "designed +6 dB, measured {measured:+.2} dB"
        );
        let cut = measure_band_gain(1000.0, 5, -6.0);
        assert!(
            (cut + 6.0).abs() < 0.3,
            "designed -6 dB, measured {cut:+.2} dB"
        );
    }

    #[test]
    fn a_boost_leaves_distant_frequencies_alone() {
        // +12 dB at 31.5 Hz must not move a 4 kHz tone (7 octaves away).
        let measured = measure_band_gain(4000.0, 0, 12.0);
        assert!(
            measured.abs() < 0.1,
            "distant band leaked {measured:+.2} dB into 4 kHz"
        );
    }

    #[test]
    fn flat_bands_are_a_wire() {
        // At 0 dB the peaking coefficients collapse to identity, so the
        // signal must come through sample-exact, not merely close.
        let mut bank: [Biquad; 10] =
            std::array::from_fn(|i| Biquad::peaking(44_100.0, EQ_BANDS[i], BAND_Q, 0.0));
        for i in 0..1000 {
            let x = ((i * 7919) % 1000) as f32 / 500.0 - 1.0; // deterministic noise
            let y = bank.iter_mut().fold(x, |s, f| f.process(s));
            assert!((x - y).abs() < 1e-5, "sample {i}: {x} became {y}");
        }
    }

    #[test]
    fn the_handle_clamps_to_the_advertised_range() {
        let h = EqHandle::default();
        h.set_gain_db(3, 40.0);
        assert_eq!(h.gains_db()[3], EQ_GAIN_RANGE_DB);
        h.set_gain_db(3, -40.0);
        assert_eq!(h.gains_db()[3], -EQ_GAIN_RANGE_DB);
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;

    /// A stereo source: 1 kHz sine on the left, silence on the right.
    struct TestStereo {
        i: usize,
        n: usize,
    }

    impl Iterator for TestStereo {
        type Item = f32;
        fn next(&mut self) -> Option<f32> {
            if self.i >= self.n {
                return None;
            }
            let frame = self.i / 2;
            let left = self.i.is_multiple_of(2);
            self.i += 1;
            Some(if left {
                (frame as f32 / 44_100.0 * 1000.0 * std::f32::consts::TAU).sin() * 0.5
            } else {
                0.0
            })
        }
    }

    impl rodio::Source for TestStereo {
        fn current_span_len(&self) -> Option<usize> {
            None
        }
        fn channels(&self) -> rodio::ChannelCount {
            rodio::ChannelCount::new(2).unwrap()
        }
        fn sample_rate(&self) -> rodio::SampleRate {
            rodio::SampleRate::new(44_100).unwrap()
        }
        fn total_duration(&self) -> Option<std::time::Duration> {
            None
        }
    }

    /// Interleaved channels must keep separate filter state. If they shared
    /// one bank, the silent right channel would inherit energy from the left
    /// through the biquad state — the classic interleaving bug.
    #[test]
    fn stereo_channels_do_not_leak_into_each_other() {
        let handle = Arc::new(EqHandle::default());
        handle.set_gain_db(5, 6.0); // +6 dB at 1 kHz
        handle.set_enabled(true);
        let out: Vec<f32> =
            EqSource::new(TestStereo { i: 0, n: 44_100 * 2 }, Arc::clone(&handle)).collect();
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        let right: Vec<f32> = out.iter().skip(1).step_by(2).copied().collect();
        let skip = left.len() / 10;
        let rms = |v: &[f32]| (v.iter().map(|s| s * s).sum::<f32>() / v.len() as f32).sqrt();
        let l_db = 20.0 * (rms(&left[skip..]) / (0.5 / 2f32.sqrt())).log10();
        assert!((l_db - 6.0).abs() < 0.3, "left measured {l_db:+.2} dB");
        assert!(
            rms(&right[skip..]) < 1e-6,
            "silence came out of the right channel at RMS {}",
            rms(&right[skip..])
        );
    }

    /// Disabled means untouched — bit-identical, not merely quiet.
    #[test]
    fn bypass_is_a_wire() {
        let handle = Arc::new(EqHandle::default());
        handle.set_gain_db(0, 12.0); // slammed, but disabled
        let reference: Vec<f32> = TestStereo { i: 0, n: 4096 }.collect();
        let through: Vec<f32> =
            EqSource::new(TestStereo { i: 0, n: 4096 }, handle).collect();
        assert_eq!(reference, through);
    }
}
