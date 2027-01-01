//! OneVolume offline milestone 1. Stereo K-weighted loudness, no gain changes.
//! Standalone: rustc --edition=2024 --test -O loudness_meter.rs -o meter_tests
//! No integrated loudness, gating or true-peak measurement.
//! Construct again when the graph rate changes. Unsupported rates return None.

#[derive(Clone, Copy, Default)]
struct State { z1: f64, z2: f64 }

impl State {
    #[inline]
    fn filter(&mut self, x: f64, c: &[f64; 5]) -> f64 {
        let y = c[0] * x + self.z1;
        self.z1 = c[1] * x - c[3] * y + self.z2;
        self.z2 = c[2] * x - c[4] * y;
        y
    }
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Reading {
    // None during startup, negative infinity for a completely silent window.
    pub momentary_lufs: Option<f64>,
    pub short_term_lufs: Option<f64>,
    pub invalid_samples: u64,
}

pub struct LoudnessMeter {
    coefficients: [[f64; 5]; 2],
    channels: [[State; 2]; 2],
    hop: usize,
    pending: usize,
    energy: f64,
    history: [f64; 300],
    next: usize,
    filled: usize,
    invalid: u64,
}

impl LoudnessMeter {
    pub fn new(rate: u32) -> Option<Self> {
        // K-weighting shelf then RLB high-pass. Order b0,b1,b2,a1,a2.
        let coefficients = match rate {
            48_000 => [
                [1.53512485958697, -2.69169618940638, 1.19839281085285,
                 -1.69065929318241, 0.73248077421585],
                [1., -2., 1., -1.99004745483398, 0.99007225036621],
            ],
            44_100 => [
                [1.5308412300503478, -2.6509799951547297, 1.169079079921587,
                 -1.6636551132560204, 0.7125954280732254],
                [1., -2., 1., -1.989169673629796, 0.9891990357870393],
            ],
            _ => return None,
        };
        Some(Self {
            coefficients, channels: [[State::default(); 2]; 2],
            hop: rate as usize / 100, pending: 0, energy: 0.,
            history: [0.; 300], next: 0, filled: 0, invalid: 0,
        })
    }

    /// Accept any planar stereo block size. Reject mismatches before updating.
    /// Retain partial 10 ms hops across callbacks. No allocation, I/O or locks.
    pub fn push(&mut self, left: &[f32], right: &[f32]) -> Result<(), &'static str> {
        if left.len() != right.len() { return Err("unequal stereo buffers"); }
        for (&l, &r) in left.iter().zip(right) {
            for (ch, sample) in [l, r].into_iter().enumerate() {
                let x = if sample.is_finite() { sample as f64 } else {
                    self.invalid = self.invalid.saturating_add(1);
                    0.
                };
                let s = &mut self.channels[ch];
                let y = s[0].filter(x, &self.coefficients[0]);
                let z = s[1].filter(y, &self.coefficients[1]);
                self.energy += z * z;
            }
            self.pending += 1;
            if self.pending == self.hop {
                self.history[self.next] = self.energy / self.hop as f64;
                self.next = (self.next + 1) % 300;
                self.filled = (self.filled + 1).min(300);
                self.pending = 0;
                self.energy = 0.;
                // Avoid prolonged subnormal processing after silence.
                for f in self.channels.iter_mut().flatten() {
                    if f.z1.abs() < 1e-30 { f.z1 = 0.; }
                    if f.z2.abs() < 1e-30 { f.z2 = 0.; }
                }
            }
        }
        Ok(())
    }

    fn window(&self, n: usize) -> Option<f64> {
        if self.filled < n { return None; }
        let sum: f64 = (0..n).map(|i| self.history[(self.next + 299 - i) % 300]).sum();
        Some(-0.691 + 10. * (sum / n as f64).log10())
    }

    /// Latest completed 10 ms boundary. Poll at the desired telemetry rate.
    pub fn reading(&self) -> Reading {
        Reading { momentary_lufs: self.window(40), short_term_lufs: self.window(300),
                  invalid_samples: self.invalid }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hz: f64) -> Vec<f32> {
        (0..4 * rate).map(|i| (0.1 * (std::f64::consts::TAU * hz * i as f64
            / rate as f64).sin()) as f32).collect()
    }

    #[test]
    fn ffmpeg_stereo_reference() {
        // FFmpeg ebur128, 4 s stereo float, identical 0.1 peak sine per side.
        for rate in [44_100, 48_000] {
            for (hz, reference) in [(60., -23.6), (1000., -20.), (6000., -16.7)] {
                let x = tone(rate, hz);
                let mut meter = LoudnessMeter::new(rate).unwrap();
                for buf in x.chunks(512) { meter.push(buf, buf).unwrap(); }
                let r = meter.reading();
                println!("{rate} Hz, {hz} Hz tone: {r:?}");
                for l in [r.momentary_lufs.unwrap(), r.short_term_lufs.unwrap()] {
                    assert!((l - reference).abs() <= 0.051);
                }
            }
        }
    }

    #[test]
    fn startup_and_silence() {
        assert!(LoudnessMeter::new(96_000).is_none());
        for rate in [44_100, 48_000] {
            let mut m = LoudnessMeter::new(rate).unwrap();
            let x = vec![0.; (rate / 100) as usize];
            for i in 1..=300 {
                m.push(&x, &x).unwrap();
                let r = m.reading();
                assert_eq!(r.momentary_lufs, (i >= 40).then_some(f64::NEG_INFINITY));
                assert_eq!(r.short_term_lufs, (i >= 300).then_some(f64::NEG_INFINITY));
            }
        }
    }

    #[test]
    fn buffer_independence_and_channel_sum() {
        let x = tone(48_000, 1000.);
        let mut a = LoudnessMeter::new(48_000).unwrap();
        let mut b = LoudnessMeter::new(48_000).unwrap();
        let mut c = LoudnessMeter::new(48_000).unwrap();
        a.push(&x, &x).unwrap();
        for chunk in x.chunks(127) { b.push(chunk,chunk).unwrap(); }
        assert_eq!(a.reading(), b.reading());
        c.push(&x, &vec![0.; x.len()]).unwrap();
        let delta = a.reading().short_term_lufs.unwrap() - c.reading().short_term_lufs.unwrap();
        assert!((delta - 3.0103).abs() < 0.001);
    }

    #[test]
    fn window_expiry() {
        let x = tone(48_000, 1000.);
        let mut m = LoudnessMeter::new(48_000).unwrap();
        m.push(&x,&x).unwrap();
        let quiet = vec![0.; 24_000];
        m.push(&quiet,&quiet).unwrap();
        let r = m.reading();
        assert!(r.momentary_lufs.unwrap() < -100.);
        assert!(r.short_term_lufs.unwrap() > -22.);
    }

    #[test]
    fn invalid_input_is_contained() {
        let mut m = LoudnessMeter::new(48_000).unwrap();
        assert!(m.push(&[1.], &[]).is_err());
        m.push(&[f32::INFINITY], &[f32::NAN]).unwrap();
        let x = tone(48_000, 1000.);
        m.push(&x, &x).unwrap();
        assert_eq!(m.reading().invalid_samples, 2);
        assert!(m.reading().short_term_lufs.unwrap().is_finite());
    }

    #[test]
    fn offline_timing() {
        use std::hint::black_box;
        let x = tone(48_000, 1000.);
        let mut m = LoudnessMeter::new(48_000).unwrap();
        let start = std::time::Instant::now();
        for _ in 0..10 {
            for chunk in x.chunks(480) {
                m.push(black_box(chunk),black_box(chunk)).unwrap();
                black_box(m.reading());
            }
        }
        let elapsed = start.elapsed().as_secs_f64();
        println!("Meter only: {:.2} us per 10 ms stereo block (4000 blocks, wall time)",
                 elapsed * 1e6 / 4000.);
    }
}

// Observation only. The callback publishes one coherent pair for the latest
// playback block. The backend diagnostic consumes it outside the audio thread.
use std::sync::atomic::{AtomicU64, Ordering};
static LATEST: AtomicU64 = AtomicU64::new(u64::MAX);

pub(crate) struct InputObserver {
    meter: Option<LoudnessMeter>,
}

#[cfg(not(feature = "dual-probe"))]
static CAP_BLOCKS: AtomicU64 = AtomicU64::new(0);
#[cfg(not(feature = "dual-probe"))]
static MAX_CUT: AtomicU64 = AtomicU64::new(0);

impl InputObserver {
    #[cfg(not(feature = "dual-probe"))]
    pub(crate) fn falling(&self) -> bool {
        let Some(meter) = self.meter.as_ref() else { return false; };
        let r = meter.reading();
        matches!((r.momentary_lufs, r.short_term_lufs),
                 (Some(m), Some(s)) if m < s - 6.0 && m < -32.0)
    }

    #[cfg(not(feature = "dual-probe"))]
    pub(crate) fn record_cut(&self, db: f32) {
        if db > 0.01 {
            CAP_BLOCKS.fetch_add(1, Ordering::Relaxed);
            MAX_CUT.fetch_max(db.to_bits() as u64, Ordering::Relaxed);
        }
    }

    pub(crate) fn new(rate: f32) -> Self {
        let meter = if rate == 44100.0 || rate == 48000.0 {
            LoudnessMeter::new(rate as u32)
        } else { None };
        Self { meter }
    }

    #[inline]
    pub(crate) fn observe(&mut self, left: &[f32], right: &[f32]) {
        let Some(meter) = self.meter.as_mut() else {
            LATEST.store(u64::MAX, Ordering::Relaxed);
            return;
        };
        if meter.push(left, right).is_err() {
            LATEST.store(u64::MAX, Ordering::Relaxed);
            return;
        }
        let r = meter.reading();
        let bits = |v: Option<f64>| (v.unwrap_or(f64::NAN) as f32).to_bits() as u64;
        LATEST.store((bits(r.momentary_lufs) << 32) | bits(r.short_term_lufs),
                     Ordering::Relaxed);
    }
}

pub(crate) fn report_latest() {
    #[cfg(not(feature = "dual-probe"))]
    {
        let count = CAP_BLOCKS.load(Ordering::Relaxed);
        if count > 0 {
            let peak = f32::from_bits(MAX_CUT.load(Ordering::Relaxed) as u32);
            eprintln!("OV trial: cumulative_cut_blocks={count} largest_cut={peak:.2} dB");
        }
    }
    let pair = LATEST.swap(u64::MAX, Ordering::Relaxed);
    if pair == u64::MAX { return; }
    let m = f32::from_bits((pair >> 32) as u32);
    let s = f32::from_bits(pair as u32);
    if !m.is_nan() && !s.is_nan() {
        eprintln!("OneVolume pre-DSP: M={m:.2} LUFS S={s:.2} LUFS");
    } else if !m.is_nan() {
        eprintln!("OneVolume pre-DSP: M={m:.2} LUFS S=warming");
    }
}

#[cfg(test)]
#[test]
fn observer_rate_change_and_passthrough() {
    let left = [0.125_f32; 480];
    let right = [-0.25_f32; 480];
    let mut observer = InputObserver::new(48000.0);
    for _ in 0..300 { observer.observe(&left, &right); }
    assert!(observer.meter.as_ref().unwrap().reading().short_term_lufs.is_some());
    observer = InputObserver::new(44100.0);
    observer.observe(&left, &right);
    assert!(observer.meter.as_ref().unwrap().reading().momentary_lufs.is_none());
    observer = InputObserver::new(96000.0);
    observer.observe(&left, &right);
    assert!(observer.meter.is_none());
    assert_eq!(left, [0.125; 480]);
    assert_eq!(right, [-0.25; 480]);
}
