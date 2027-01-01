/// Experimental three-band frequency splitter.
/// Allocation-free processing with sample-rate-aware filters.

#[derive(Debug, Clone, Copy)]
struct LowPass {
    state: f32,
    alpha: f32,
}

impl LowPass {
    fn new(sample_rate: f32, cutoff: f32) -> Self {
        let alpha = 1.0 - (
            -2.0 * std::f32::consts::PI * cutoff / sample_rate
        ).exp();

        Self { state: 0.0, alpha }
    }

    fn process(&mut self, sample: f32) -> f32 {
        self.state += self.alpha * (sample - self.state);
        self.state
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BandSplitter {
    low: LowPass,
    upper: LowPass,
}

impl BandSplitter {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            low: LowPass::new(sample_rate, 250.0),
            upper: LowPass::new(sample_rate, 4000.0),
        }
    }

    pub fn process(&mut self, sample: f32) -> [f32; 3] {
        let low = self.low.process(sample);
        let upper = self.upper.process(sample);

        [low, upper - low, sample - upper]
    }
}

/// Experimental stereo-linked multiband compressor.
#[derive(Debug, Clone, Copy)]
pub struct MultibandProcessor {
    left: BandSplitter,
    right: BandSplitter,
    envelope: [f32; 3],
    attack: f32,
    release: f32,
}

impl MultibandProcessor {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            left: BandSplitter::new(sample_rate),
            right: BandSplitter::new(sample_rate),
            envelope: [0.0; 3],
            attack: 1.0 - (-1.0 / (sample_rate * 0.010)).exp(),
            release: 1.0 - (-1.0 / (sample_rate * 0.150)).exp(),
        }
    }

    pub fn process_stereo(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let thresholds = [0.10_f32, 0.16, 0.10];
        let ratios = [3.0_f32, 2.0, 3.0];

        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let lb = self.left.process(*l);
            let rb = self.right.process(*r);

            let mut out_l = 0.0;
            let mut out_r = 0.0;

            for b in 0..3 {
                let level = lb[b].abs().max(rb[b].abs());

                let coefficient = if level > self.envelope[b] {
                    self.attack
                } else {
                    self.release
                };

                self.envelope[b] +=
                    coefficient * (level - self.envelope[b]);

                let gain = if self.envelope[b] > thresholds[b] {
                    (thresholds[b] / self.envelope[b])
                        .powf(1.0 - 1.0 / ratios[b])
                        .max(0.25)
                } else {
                    1.0
                };

                out_l += lb[b] * gain;
                out_r += rb[b] * gain;
            }

            *l = out_l;
            *r = out_r;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_reconstruct_original_signal() {
        for rate in [44100.0, 48000.0, 96000.0] {
            let mut splitter = BandSplitter::new(rate);

            for i in 0..10000 {
                let sample = (i as f32 * 0.13).sin();
                let bands = splitter.process(sample);
                let reconstructed: f32 = bands.iter().sum();

                assert!((sample - reconstructed).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn separates_frequency_bands() {
        for rate in [44100.0_f32, 48000.0, 96000.0] {
            for (frequency, expected) in [
                (60.0_f32, 0_usize),
                (1000.0, 1),
                (10000.0, 2),
            ] {
                let mut splitter = BandSplitter::new(rate);
                let mut energy = [0.0_f32; 3];

                for i in 0..rate as usize {
                    let sample = (
                        2.0 * std::f32::consts::PI
                        * frequency * i as f32 / rate
                    ).sin();

                    let bands = splitter.process(sample);

                    if i > 2048 {
                        for b in 0..3 {
                            energy[b] += bands[b] * bands[b];
                        }
                    }
                }

                for b in 0..3 {
                    if b != expected {
                        assert!(
                            energy[expected] > energy[b],
                            "Rate {rate}, frequency {frequency}: {energy:?}"
                        );
                    }
                }
            }
        }
    }

    fn measure_compression(frequency: f32, amplitude: f32) -> f32 {
        let rate = 48000.0;
        let mut processor = MultibandProcessor::new(rate);

        let mut left: Vec<f32> = (0..48000)
            .map(|i| amplitude * (
                2.0 * std::f32::consts::PI
                * frequency * i as f32 / rate
            ).sin())
            .collect();

        let mut right = left.clone();

        let input_energy: f32 = left[24000..]
            .iter().map(|s| s * s).sum();

        processor.process_stereo(&mut left, &mut right);

        let output_energy: f32 = left[24000..]
            .iter().map(|s| s * s).sum();

        10.0 * (output_energy / input_energy).log10()
    }

    #[test]
    fn compressor_preserves_quiet_audio() {
        for frequency in [60.0, 1000.0, 10000.0] {
            let gain = measure_compression(frequency, 0.02);
            assert!(gain.abs() < 0.01, "Unexpected gain: {gain}");
        }
    }

    #[test]
    fn compressor_reduces_loud_audio() {
        for frequency in [60.0, 1000.0, 10000.0] {
            let gain = measure_compression(frequency, 0.8);
            println!("Frequency {frequency} Hz: {gain:.2} dB");
            assert!(gain < -2.0, "Insufficient compression: {gain}");
        }
    }

    #[test]
    fn compressor_preserves_stereo_balance() {
        let mut processor = MultibandProcessor::new(48000.0);
        let mut left = vec![0.8; 48000];
        let mut right = vec![0.4; 48000];

        processor.process_stereo(&mut left, &mut right);

        for (l, r) in left.iter().zip(right.iter()) {
            assert!((*l - 2.0 * *r).abs() < 1e-6);
        }
    }

    #[test]
    fn compressor_preserves_silence() {
        let mut processor = MultibandProcessor::new(48000.0);
        let mut left = [0.0; 1024];
        let mut right = [0.0; 1024];

        processor.process_stereo(&mut left, &mut right);

        assert!(left.iter().all(|s| *s == 0.0));
        assert!(right.iter().all(|s| *s == 0.0));
    }

    #[test]
    #[ignore]
    fn benchmark_multiband() {
        use std::time::Instant;
        use std::hint::black_box;

        for rate in [44100.0_f32, 48000.0, 96000.0] {
            let mut processor = MultibandProcessor::new(rate);

            let original: Vec<f32> = (0..1024)
                .map(|i| {
                    0.4 * (i as f32 * 0.01).sin()
                    + 0.3 * (i as f32 * 0.13).sin()
                    + 0.2 * (i as f32 * 1.3).sin()
                })
                .collect();

            let mut left = original.clone();
            let mut right = original.clone();
            let iterations = 10000;
            let start = Instant::now();

            for _ in 0..iterations {
                left.copy_from_slice(&original);
                right.copy_from_slice(&original);

                processor.process_stereo(&mut left, &mut right);
                black_box((&left, &right));
            }

            let elapsed = start.elapsed().as_secs_f64();
            let duration = iterations as f64 * 1024.0 / rate as f64;

            println!(
                "Rate: {rate} Hz | Speed: {:.1}x realtime | CPU time: {:.2}% | Average block: {:.3} ms",
                duration / elapsed,
                elapsed / duration * 100.0,
                elapsed * 1000.0 / iterations as f64
            );
        }
    }

    #[test]
    fn silence_remains_silent() {
        let mut splitter = BandSplitter::new(48000.0);

        for _ in 0..1024 {
            assert_eq!(splitter.process(0.0), [0.0; 3]);
        }
    }
}
