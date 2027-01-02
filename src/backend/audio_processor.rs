use super::multiband::MultibandProcessor;

#[derive(Debug, Clone, Copy)]
pub struct AudioProcessor {
    sample_rate: f32,
    current_gain_db: f32,
    recovery_db: f32,
    opening: Opening,
    target_gain_db: f32,
    limiter_gain_db: f32,
    detector_db: f32,
    pause_samples: usize,
    resume_left: usize,
    multiband: MultibandProcessor,
}

// At 48 kHz, analyse half-millisecond slices using at most 2.5 ms
// already waiting in the queue. Preview frames are never consumed.
#[derive(Debug, Clone, Copy, Default)]
struct Opening {
    // Frame counts at 48 kHz. Arm after 180 ms of loud audio.
    // Silence holds the 160 ms opening window. The last 20 ms fade out.
    loud: usize,
    remaining: usize,
    mix: f32,
    variable_frames: usize,
    hold: usize,
    spectral: [f32; 3],
    history: usize,
    maximum: f32,
    sum: f32,
}

impl Opening {
    const ARM: usize = 180 * 48;
    const WINDOW: usize = 160 * 48;

    // Power and peak include the preview. raw_peak and energy cover
    // only this slice so each input frame contributes to history once.
    fn observe(&mut self, power: f32, peak: f32, raw_peak: f32, energy: f32, n: usize) -> f32 {
        if power > 0.050 || raw_peak < 0.001 {
            self.history = 0;
            self.maximum = 0.0;
            self.sum = 0.0;
        }
        if power > 0.050 {
            self.loud = (self.loud + n).min(Self::ARM);
            self.remaining = if self.loud >= Self::ARM { Self::WINDOW } else { 0 };
            self.variable_frames = 0;
            return 0.0;
        }
        if raw_peak < 0.001 {
            self.loud = 0;
            self.variable_frames = 0;
            return 0.0;
        }
        self.loud = self.loud.saturating_sub(n * 4);
        if self.remaining == 0 { return 0.0; }
        self.remaining = self.remaining.saturating_sub(n);
        // Distinguish steady moderate dips from syllables by their
        // envelope over 5 ms. Do not count a preceding loud tail.
        if raw_peak > 0.38 {
            self.history = 0;
            self.maximum = 0.0;
            self.sum = 0.0;
        } else {
            self.history += n;
            self.maximum = self.maximum.max(raw_peak);
            self.sum += energy;
        }
        self.variable_frames = self.variable_frames.saturating_sub(n);
        if self.history >= 120 && self.maximum*self.maximum*self.history as f32 > 4.5*self.sum {
            self.variable_frames = 960;
        }
        if self.history >= 240 {
            let mean = self.sum / self.history as f32;
            if mean > 0.00003 && self.maximum*self.maximum > 3.0*mean {
                self.variable_frames = 960;
            }
            self.history = 0;
            self.maximum = 0.0;
            self.sum = 0.0;
        }
        let variation = if self.variable_frames == 0 {
            ((0.0024 - power) / 0.0007).clamp(0.0, 1.0)
        } else { 1.0 };
        let gate = ((power - 0.00001) / 0.00009).clamp(0.0, 1.0);
        let ceiling = ((0.26-peak)/0.025).clamp(0.0,1.0)
            .min(((0.023-power)/0.005).clamp(0.0,1.0));
        gate * variation * ceiling * (self.remaining as f32 / 960.0).min(1.0)
    }
}

impl AudioProcessor {
    pub const TARGET_DB: f32 = -21.5;

    const MIN_GAIN_DB: f32 = -24.0;
    const MAX_GAIN_DB: f32 = 18.0;
    const SILENCE_FLOOR_DB: f32 = -60.0;

    // Loudness detector.
    const DETECTOR_ATTACK_SECONDS: f32 = 0.020;
    const DETECTOR_RELEASE_SECONDS: f32 = 0.100;

    // Gain movement.
    // Cuts react relatively quickly; boosts/recovery are deliberately slow.
    const ATTACK_SECONDS: f32 = 0.001;
    const RELEASE_SECONDS: f32 = 0.250;

    // Maximum audible movement of the leveler's gain.
    // The independent peak limiter remains unrestricted and fast.
    const MAX_GAIN_CUT_DB_PER_SEC: f32 = 600.0;
    const MAX_GAIN_BOOST_DB_PER_SEC: f32 = 24.0;

    // Ignore small errors around the target to prevent pumping.
    const TARGET_DEADBAND_DB: f32 = 1.0;

    // Independent safety limiter.
    const LIMITER_CEILING_DB: f32 = -1.0;
    const LIMITER_RELEASE_SECONDS: f32 = 0.400;

    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            current_gain_db: 0.0,
            recovery_db: 0.0,
            opening: Opening::default(),
            target_gain_db: 0.0,
            limiter_gain_db: 0.0,
            detector_db: f32::NEG_INFINITY,
            pause_samples: 0, resume_left: 0,
            multiband: MultibandProcessor::new(sample_rate),
        }
    }

    pub fn current_gain_db(&self) -> f32 {
        let gain = self.current_gain_db + self.recovery_db;
        let mix = self.opening.mix;
        if mix == 0.0 { return gain; }
        let scale = 10.0_f32.powf(gain / 20.0);
        20.0 * (scale + mix * (1.0 - scale)).log10()
    }

    pub fn limiter_gain_db(&self) -> f32 {
        self.limiter_gain_db
    }

    #[cfg(test)]
    fn rms_db(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return f32::NEG_INFINITY;
        }

        let sum_sq: f32 = samples.iter().map(|s| s * s).sum();

        20.0 * (sum_sq / samples.len() as f32).sqrt().max(1e-9).log10()
    }

    fn smooth_toward(current: f32, target: f32, dt: f32, attack_s: f32, release_s: f32) -> f32 {
        let time_constant = if target < current {
            attack_s
        } else {
            release_s
        };

        if time_constant <= 0.0 {
            return target;
        }

        let coeff = 1.0 - (-dt / time_constant).exp();

        current + (target - current) * coeff
    }

    fn smooth_gain_toward(
        current: f32,
        target: f32,
        dt: f32,
        attack_s: f32,
        release_s: f32,
    ) -> f32 {
        let smoothed = Self::smooth_toward(current, target, dt, attack_s, release_s);

        if dt <= 0.0 {
            return current;
        }

        let max_delta = if smoothed < current {
            Self::MAX_GAIN_CUT_DB_PER_SEC * dt
        } else {
            Self::MAX_GAIN_BOOST_DB_PER_SEC * dt
        };

        current + (smoothed - current).clamp(-max_delta, max_delta)
    }

    fn apply_gain_ramp(
        left: &mut [f32],
        right: &mut [f32],
        start_db: f32,
        end_db: f32,
    ) {
        let n = left.len().min(right.len());

        if n == 0 {
            return;
        }

        let mut gain = 10.0_f32.powf(start_db / 20.0);

        let step = 10.0_f32.powf(
            (end_db - start_db) / (20.0 * n as f32)
        );

        let final_gain = 10.0_f32.powf(end_db / 20.0);

        for i in 0..n {
            gain = if i + 1 == n {
                final_gain
            } else {
                gain * step
            };

            left[i] *= gain;
            right[i] *= gain;
        }
    }

    fn apply_peak_limiter(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        previous_gain_db: f32,
    ) {
        let n = left.len().min(right.len());

        if n == 0 {
            return;
        }

        let ceiling = 10.0_f32.powf(
            Self::LIMITER_CEILING_DB / 20.0
        );

        let release = 1.0 - (
            -1.0 / (
                self.sample_rate
                * Self::LIMITER_RELEASE_SECONDS
            )
        ).exp();

        // Avoid retaining redundant attenuation when
        // the normalization controller reduces gain.
        let leveler_cut = (
            previous_gain_db - self.current_gain_db
        ).max(0.0);

        let compensation = 10.0_f32.powf(
            leveler_cut / (20.0 * n as f32)
        );

        let mut gain = 10.0_f32.powf(
            self.limiter_gain_db / 20.0
        ).clamp(0.0, 1.0);

        for i in 0..n {
            gain = (gain * compensation).min(1.0);

            gain += release * (1.0 - gain);

            let peak = left[i].abs().max(right[i].abs());

            if peak > ceiling {
                gain = gain.min(ceiling / peak);
            }

            left[i] *= gain;
            right[i] *= gain;
        }

        self.limiter_gain_db =
            20.0 * gain.max(1e-20).log10();
    }

    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.process_inner(left, right, true, false, &[]);
    }

    pub fn process_preview(&mut self, left: &mut [f32], right: &mut [f32], preview: &[[f32;2]]) {
        self.process_inner(left, right, true, false, preview);
    }

    #[cfg(any(test, not(feature = "dual-probe")))]
    pub(crate) fn reset_trial_timing(&mut self) {
        self.pause_samples = 0;
        self.resume_left = 0;
    }

    #[cfg(any(test, not(feature = "dual-probe")))]
    pub(crate) fn process_trial(&mut self, left: &mut [f32], right: &mut [f32],
                                falling: bool) -> f32 {
        self.process_inner(left, right, true, falling, &[])
    }

    // Float audio may legitimately exceed unity. Reject only invalid data
    // or extreme magnitudes beyond 24 dB of headroom.
    #[inline]
    pub(crate) fn clean_samples(left: &mut [f32], right: &mut [f32]) {
        for value in left.iter_mut().chain(right.iter_mut()) {
            if !value.is_finite() || value.abs() > 16.0 {
                *value = 0.0;
            }
        }
    }

    fn process_inner(&mut self, left: &mut [f32], right: &mut [f32],
                     trial: bool, falling: bool, preview: &[[f32;2]]) -> f32 {
        let n = left.len().min(right.len());

        if n == 0 {
            return 0.0;
        }

        let left = &mut left[..n];
        let right = &mut right[..n];

        let dt = n as f32 / self.sample_rate;

        Self::clean_samples(left, right);

        // Detect silence from the original, unprocessed signal.
        let raw_sum_sq: f32 = left.iter().chain(right.iter())
            .map(|s| s * s).sum();

        let raw_input_db = 20.0
            * (raw_sum_sq / (2 * n) as f32)
                .sqrt().max(1e-9).log10();

        let is_silent = raw_input_db < Self::SILENCE_FLOOR_DB;


        // Trial counts complete silent buffers, exactly as in the offline probe.
        let mut cap_cut = 0.0;
        if trial {
            let previous = self.pause_samples;
            self.pause_samples = if is_silent { previous.saturating_add(n) } else { 0 };
            if !is_silent && previous >= (self.sample_rate * 0.200).round() as usize {
                self.resume_left = (self.sample_rate * 0.250).round() as usize;
            }
            if self.resume_left > 0 && !is_silent {
                let peak = left.iter().chain(right.iter())
                    .map(|s| s.abs()).fold(0.0_f32, f32::max);
                let budget = (-6.0 - 20.0 * peak.max(1e-9).log10()).max(0.0);
                cap_cut = (self.current_gain_db - budget).max(0.0);
                self.current_gain_db = self.current_gain_db.min(budget);
            }
            self.resume_left = self.resume_left.saturating_sub(n);
        }

        // Reject stale positive gain on a hot block, even with no pause.
        // The pause diagnostic above still counts only post-silence cuts.
        let peak = left.iter().chain(right.iter()).map(|s| s.abs()).fold(0.0_f32, f32::max);
        let peak_budget = -6.0 - 20.0 * peak.max(1e-9).log10();
        let budget = (-18.0 - raw_input_db).min(peak_budget).max(0.0);
        self.current_gain_db = self.current_gain_db.min(budget);

        let mut dry = [[0.0_f32; 2]; 2048];
        let previewing = preview.len() >= 120 && n <= dry.len() && self.sample_rate == 48000.0;
        if previewing {
            for i in 0..n { dry[i] = [left[i],right[i]]; }
        } else {
            // A briefly empty queue can supply a zero block without preview.
            // Keep only the armed time, never a stale mix or spectral estimate.
            // Any active block without lookahead still takes the normal path.
            let remaining = if peak == 0.0 && self.pause_samples <= 96_000 {
                self.opening.remaining
            } else { 0 };
            self.opening = Opening { remaining, ..Opening::default() };
        }

        // Adaptive stereo-linked frequency compression.
        self.multiband.process_stereo(left, right);

        // ------------------------------------------------------------
        // 1. Loudness detector
        // ------------------------------------------------------------

        let sum_sq: f32 = left.iter().chain(right.iter()).map(|s| s * s).sum();

        let input_db = 20.0 * (sum_sq / (2 * n) as f32).sqrt().max(1e-9).log10();

        if is_silent || input_db < Self::SILENCE_FLOOR_DB {
            // Silence: freeze the detector so it cannot decay into a fake "too quiet" reading.
        } else if self.detector_db.is_finite() {
            self.detector_db = Self::smooth_toward(
                self.detector_db,
                input_db,
                dt,
                Self::DETECTOR_RELEASE_SECONDS,
                Self::DETECTOR_ATTACK_SECONDS,
            );
        } else if input_db >= Self::SILENCE_FLOOR_DB {
            self.detector_db = input_db;
        }

        let detected_db = self.detector_db;

        // ------------------------------------------------------------
        // 2. Hysteresis / deadband
        //
        // Small changes around -21.5 dB are deliberately ignored.
        // This prevents the leveler from constantly moving the gain
        // in response to normal speech/music fluctuations.
        // ------------------------------------------------------------

        if is_silent || input_db < Self::SILENCE_FLOOR_DB || !detected_db.is_finite() || detected_db < Self::SILENCE_FLOOR_DB {
            // Cancel any unfinished ramp while the detector is gated.
            // Keep processing samples and releasing the independent limiter.
            self.target_gain_db = self.current_gain_db;
        } else {
            let error_db = Self::TARGET_DB - detected_db;

            if error_db > Self::TARGET_DEADBAND_DB {
                // Audio is meaningfully too quiet.
                self.target_gain_db = (error_db - Self::TARGET_DEADBAND_DB)
                    .clamp(Self::MIN_GAIN_DB, Self::MAX_GAIN_DB);
            } else if error_db < -Self::TARGET_DEADBAND_DB {
                // Audio is meaningfully too loud.
                self.target_gain_db = (error_db + Self::TARGET_DEADBAND_DB)
                    .clamp(Self::MIN_GAIN_DB, Self::MAX_GAIN_DB);
            } else {
                // Input is already within the target range.
                // Return smoothly toward neutral gain.
                self.target_gain_db = 0.0;
            }
        }

        // ------------------------------------------------------------
        // 3. Smooth gain movement
        // ------------------------------------------------------------

        if trial && falling && !is_silent {
            self.target_gain_db = self.target_gain_db.min(self.current_gain_db.max(0.0));
        }
        self.target_gain_db = self.target_gain_db.min(budget);
        let previous_gain_db = self.current_gain_db;

        self.current_gain_db = Self::smooth_gain_toward(
            self.current_gain_db,
            self.target_gain_db,
            dt,
            Self::ATTACK_SECONDS,
            Self::RELEASE_SECONDS,
        );

        // The band envelopes can still attenuate quiet openings while
        // releasing a loud passage. Keep the original taper and limit the
        // *total* extra correction to 0.95 dB, including mixed blocks.
        let weight = ((raw_input_db + 55.0) / 8.0).clamp(0.0, 1.0)
            .min(((Self::TARGET_DB - raw_input_db) / 5.0).clamp(0.0, 1.0));
        let band_loss = (raw_input_db - input_db).max(0.0);
        let bound = |g: f32| {
            let cut = (-g).max(0.0);
            let original = cut.min(12.0) * weight;
            let remaining = (cut - original).max(0.0)
                * ((raw_input_db + 35.0) / 5.0).clamp(0.0, 1.0);
            let restore = band_loss * (cut / 2.0).min(1.0);
            let extra = ((remaining + restore) * weight).min(0.95);
            (original + extra).min(12.0)
        };
        let start = self.recovery_db.min(bound(previous_gain_db));
        self.recovery_db = if is_silent {
            self.recovery_db
        } else {
            bound(self.current_gain_db).min(start + dt * 1800.0)
        };
        Self::apply_gain_ramp(
            left, right,
            previous_gain_db + if is_silent { self.recovery_db } else { start },
            self.current_gain_db + self.recovery_db,
        );

        // ------------------------------------------------------------
        // 4. Independent final peak limiter
        // ------------------------------------------------------------

        // Crossfade both channels towards the dry input together.
        // The controller keeps tracking normally and the final limiter
        // sees the mixed samples. No buffer growth or extra waiting.
        if previewing {
            for i in (0..n).step_by(24) {
                let end = (i+24).min(n);
                let mut energy = 0.0;
                let mut top = 0.0_f32;
                let mut now = 0.0_f32;
                let mut recent = 0.0;
                let mut slope = 0.0_f32;
                let mut both = 0.0;
                let mut curvature = 0.0_f32;
                let mut last = [0.0; 2];
                let mut diff = [0.0; 2];
                let mut next_sum = 0.0;
                let mut next_peak = 0.0_f32;
                for j in i..end+120 {
                    let [a,b] = if j<n { dry[j] } else { preview[j-n] };
                    if j >= end+24 {
                        both += a*a + b*b;
                        for (k, sample) in [a,b].iter().enumerate() {
                            let delta = sample - last[k];
                            if j >= end+26 {
                                slope += delta * delta;
                                curvature += (delta - diff[k]).powi(2);
                            }
                            diff[k] = delta;
                            last[k] = *sample;
                        }
                    }
                    let v = a.abs().max(b.abs());
                    if j >= end+24 { next_sum += v*v; next_peak = next_peak.max(v); }
                    if j < i+120 { energy += v*v; top = top.max(v); }
                    if j<end {now = top; recent = energy;}
                }
                // Start fading before a sustained return reaches this slice.
                let sustained = next_sum > 0.005 * 96.0 && next_peak*next_peak*96.0 < 2.8 * next_sum;
                let mut weight = self.opening.observe(energy/120.0,top,now,recent,end-i);
                // The last 2 ms of preview describe a returning attack.
                // Compare energy with first and second differences on
                // both channels. Ratios are independent of volume.
                let [power_avg, slope_avg, curvature_avg] = &mut self.opening.spectral;
                *power_avg += 0.2 * (both - *power_avg);
                *slope_avg += 0.2 * (slope - *slope_avg);
                *curvature_avg += 0.2 * (curvature - *curvature_avg);
                // Keep steady dips distinct even when the preceding
                // transition is still in the envelope history.
                if curvature * both < 1.6 * slope * slope && next_peak > 0.062 {
                    weight = 0.0;
                }
                let tonal = (*power_avg > 0.005 * 192.0 && *slope_avg > 0.019 * *power_avg
                    && *curvature_avg < 0.074 * *slope_avg && next_sum > 0.004 * 96.0)
                    || (next_sum > 0.005 * 96.0 && slope > 0.021 * both && curvature < 0.073 * slope);
                let broad = curvature * both > 1.7 * slope * slope;
                let varied = self.opening.variable_frames > 0 && broad && curvature < 0.8 * slope
                    && (next_sum < 0.018 * 96.0 || curvature * both > 4.5 * slope * slope);
                if (next_sum > 0.020 * 96.0 && slope < 0.006 * both)
                    || (next_sum > 0.009 * 96.0 && !broad && slope > 0.012 * both) {
                    self.opening.hold = 240;
                }
                // Hold through the zero crossings of a low, steady return.
                if curvature < 0.009 * slope && next_peak > 0.06 {
                    self.opening.hold = self.opening.hold.max(96);
                }
                let bass = slope < 0.00025 * both;
                if (bass && next_peak > 0.10) || (next_sum > 0.005 * 96.0 && slope > 0.09 * both)
                    || (next_sum > 0.008 * 96.0 && !varied && next_peak*next_peak*96.0 < 2.7*next_sum) {
                    self.opening.hold = self.opening.hold.max(165);
                }
                self.opening.hold = self.opening.hold.saturating_sub(end-i);
                let target = if previous_gain_db < 0.0 && self.opening.hold == 0 && !tonal && (!sustained || varied) && (next_sum < 0.006*96.0 || varied) {
                    if varied && self.opening.remaining > 0 && next_sum > 0.0001*96.0 {
                        weight.max(((0.39-top)/0.03).clamp(0.0,1.0)
                            .min(((0.05-energy/120.0)/0.009).clamp(0.0,1.0))
                            * (self.opening.remaining as f32 / 960.0).min(1.0))
                    } else { weight }
                } else { 0.0 };
                let step = (target-self.opening.mix)/(end-i) as f32;
                for j in i..end {
                    self.opening.mix += step;
                    left[j] += self.opening.mix * (dry[j][0]-left[j]);
                    right[j] += self.opening.mix * (dry[j][1]-right[j]);
                }
                self.opening.mix = target;
            }
        }

        self.apply_peak_limiter(
            left,
            right,
            previous_gain_db,
        );
        cap_cut
    }
}

impl Default for AudioProcessor {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn tone(amplitude: f32, n: usize) -> Vec<f32> {
        vec![amplitude; n]
    }

    fn run_for(processor: &mut AudioProcessor, amplitude: f32, buffer_len: usize, buffers: usize) {
        for _ in 0..buffers {
            let mut left = tone(amplitude, buffer_len);
            let mut right = tone(amplitude, buffer_len);

            processor.process_stereo(&mut left, &mut right);
        }
    }

    #[test]
    fn limiter_coordinates_with_leveler_cuts() {
        let mut coordinated = AudioProcessor::new(SR);
        coordinated.limiter_gain_db = -12.0;
        coordinated.current_gain_db = -6.0;

        let mut ordinary = coordinated;

        let mut left = [0.1_f32; 480];
        let mut right = [-0.05_f32; 480];

        coordinated.apply_peak_limiter(
            &mut left,
            &mut right,
            6.0,
        );

        assert!(left[0] < 0.03);
        assert!((left[479] - 0.1).abs() < 0.0001);
        assert!(coordinated.limiter_gain_db.abs() < 0.01);

        for i in 0..480 {
            assert!((right[i] + left[i] * 0.5).abs() < 1e-6);
        }

        let mut left = [0.1_f32; 480];
        let mut right = [-0.05_f32; 480];

        ordinary.apply_peak_limiter(
            &mut left,
            &mut right,
            -6.0,
        );

        assert!(ordinary.limiter_gain_db < -10.0);
    }

    #[test]
    fn gain_ramp_is_continuous_and_stereo_linked() {
        for n in [32, 64, 128, 256, 480, 512, 1024, 2048] {
            for (start, end) in [
                (-12.0_f32, 6.0_f32),
                (6.0_f32, -12.0_f32),
                (0.0_f32, 0.0_f32),
            ] {
                let mut left = vec![1.0_f32; n];
                let mut right = vec![-0.5_f32; n];

                AudioProcessor::apply_gain_ramp(
                    &mut left,
                    &mut right,
                    start,
                    end,
                );

                let mut previous_db = start;
                let expected_step = (end - start) / n as f32;

                for i in 0..n {
                    let actual_db =
                        20.0 * left[i].log10();

                    assert!(left[i].is_finite());
                    assert!(right[i].is_finite());

                    assert!(
                        (actual_db - previous_db
                            - expected_step).abs() < 0.005
                    );

                    assert!(
                        (right[i] + left[i] * 0.5)
                            .abs() < 1e-6
                    );

                    previous_db = actual_db;
                }

                assert!(
                    (previous_db - end).abs() < 0.001
                );
            }
        }
    }

    #[test]
    fn gain_calculation_targets_minus_21_5_db() {
        let mut processor = AudioProcessor::new(SR);

        run_for(&mut processor, 0.02, 1024, 700);

        let mut left = tone(0.02, 1024);
        let mut right = tone(0.02, 1024);

        processor.process_stereo(&mut left, &mut right);

        let out_db = AudioProcessor::rms_db(&left);

        assert!(
            (out_db - AudioProcessor::TARGET_DB).abs() <= AudioProcessor::TARGET_DEADBAND_DB + 0.1,
            "expected output within the target deadband around {} dB, got {out_db}",
            AudioProcessor::TARGET_DB
        );
    }

    #[test]
    fn quiet_audio_is_boosted() {
        let mut processor = AudioProcessor::new(SR);

        run_for(&mut processor, 0.005, 1024, 400);

        assert!(
            processor.current_gain_db() > 1.0,
            "expected positive boost, got {} dB",
            processor.current_gain_db()
        );
    }

    #[test]
    fn loud_audio_is_attenuated() {
        let mut processor = AudioProcessor::new(SR);

        run_for(&mut processor, 0.5, 1024, 400);

        assert!(
            processor.current_gain_db() < -1.0,
            "expected attenuation, got {} dB",
            processor.current_gain_db()
        );
    }

    #[test]
    fn attack_is_faster_than_release() {
        let mut processor = AudioProcessor::new(SR);

        run_for(&mut processor, 0.02, 1024, 400);

        let gain_before = processor.current_gain_db();

        let mut left = tone(0.9, 1024);
        let mut right = tone(0.9, 1024);

        processor.process_stereo(&mut left, &mut right);

        let gain_after_loud = processor.current_gain_db();
        let attack_move = gain_before - gain_after_loud;

        let mut left = tone(0.02, 1024);
        let mut right = tone(0.02, 1024);

        processor.process_stereo(&mut left, &mut right);

        let release_move = processor.current_gain_db() - gain_after_loud;

        assert!(attack_move > release_move);
    }

    #[test]
    fn no_abrupt_per_buffer_jump() {
        let mut processor = AudioProcessor::new(SR);

        run_for(&mut processor, 0.02, 1024, 400);

        let gain_before = processor.current_gain_db();

        let loud = tone(0.9, 1024);
        let input_db = AudioProcessor::rms_db(&loud);

        let fully_settled_target = (AudioProcessor::TARGET_DB - input_db)
            .clamp(AudioProcessor::MIN_GAIN_DB, AudioProcessor::MAX_GAIN_DB);

        let mut left = loud.clone();
        let mut right = loud;

        processor.process_stereo(&mut left, &mut right);

        let gain_after = processor.current_gain_db();
        let first_step = (gain_after - gain_before).abs();
        let total_move = (fully_settled_target - gain_before).abs();

        assert!(
            first_step < total_move,
            "gain moved too far in one buffer: step={first_step}, total={total_move}"
        );
    }

    #[test]
    fn near_silence_does_not_chase_gain() {
        let mut processor = AudioProcessor::new(SR);

        run_for(&mut processor, 0.005, 1024, 400);

        let gain_before = processor.current_gain_db();

        run_for(&mut processor, 1e-8, 1024, 100);

        let gain_after = processor.current_gain_db();

        assert!(
            (gain_after - gain_before).abs() < 2.0,
            "near silence caused excessive gain movement: before={gain_before}, after={gain_after}"
        );
    }

    #[test]
    fn pause_guard_freezes_pending_boost_and_checks_return() {
        let mut p = AudioProcessor::new(SR);
        run_for(&mut p, 0.005, 480, 10);
        let before = p.current_gain_db();
        assert!((before - 2.4).abs() < 0.01);
        assert!(p.target_gain_db > before);
        run_for(&mut p, 0.0, 480, 100);
        let one = p.current_gain_db();
        run_for(&mut p, 0.0, 480, 200);
        let three = p.current_gain_db();
        let mut l = [0.5_f32; 480];
        let mut r = l;
        p.process_stereo(&mut l, &mut r);
        let peak = l.iter().chain(&r).map(|v| v.abs()).fold(0.0_f32, f32::max);
        println!("Pause check: {before:+.2} -> {one:+.2} -> {three:+.2} dB");
        println!("Return: gain={:+.2} limiter={:+.2} peak={peak:.5}",
                 p.current_gain_db(), p.limiter_gain_db());
        assert_eq!(one, before, "pending boost drifted");
        assert_eq!(three, before);
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        assert!(peak > 0.0 && peak <= 10.0_f32.powf(-1.0 / 20.0) + 1e-5);
        run_for(&mut p, 0.5, 480, 100);
        assert!(p.current_gain_db() < 0.0);
    }

    #[test]
    fn pause_guard_freezes_pending_cut() {
        for (rate, n) in [(44_100.0, 128), (48_000.0, 128)] {
            let mut p = AudioProcessor::new(rate);
            run_for(&mut p, 0.5, n, 1);
            let before = p.current_gain_db();
            assert!(before < 0.0 && p.target_gain_db < before);
            run_for(&mut p, 1e-8, n, 100);
            assert_eq!(p.current_gain_db(), before, "pending cut drifted");
        }
    }


    #[test]
    fn trial_resume_timing_and_quiet_preservation() {
        for rate in [44_100_u32, 48_000] {
            let n = rate as usize / 100;
            for (gap, amplitude, expected) in [(19, 0.6, false), (20, 0.6, true),
                                               (25, 0.01, false), (30, 0.6, true)] {
                let mut p = AudioProcessor::new(rate as f32);
                p.current_gain_db = 12.0;
                p.target_gain_db = 12.0;
                for _ in 0..gap {
                    p.process_trial(&mut vec![0.; n], &mut vec![0.; n], false);
                }
                let mut l = vec![amplitude; n];
                let mut r = l.clone();
                let cut = p.process_trial(&mut l, &mut r, false);
                assert_eq!(cut > 0.01, expected);
                assert!(l.iter().all(|x| x.is_finite() && x.abs() <= 0.89127));
                if amplitude < 0.1 { assert!(p.current_gain_db() >= 12.0); }
            }
        }
    }

    #[test]
    fn trial_fade_and_reset() {
        let mut p = AudioProcessor::new(SR);
        p.process_trial(&mut [0.005; 480], &mut [0.005; 480], true);
        assert_eq!(p.current_gain_db(), 0.0);
        p.process_trial(&mut [0.005; 480], &mut [0.005; 480], false);
        assert!(p.current_gain_db() > 0.0);
        p.process_trial(&mut [0.; 480], &mut [0.; 480], false);
        p.reset_trial_timing();
        assert_eq!((p.pause_samples, p.resume_left), (0, 0));
    }

    #[test]
    fn trial_window_expires() {
        let mut p = AudioProcessor::new(SR);
        p.pause_samples = 9600;
        for _ in 0..25 {
            p.process_trial(&mut [0.005; 480], &mut [0.005; 480], false);
        }
        assert_eq!(p.resume_left, 0);
        assert!(p.current_gain_db() > 0.0);
        assert_eq!(p.process_trial(&mut [0.6; 480], &mut [0.6; 480], false), 0.0);
    }
    #[test]
    fn silence_holds_gain_instead_of_chasing() {
        let mut processor = AudioProcessor::new(SR);

        run_for(&mut processor, 0.5, 1024, 400);

        let gain_before_silence = processor.current_gain_db();

        run_for(&mut processor, 0.0, 1024, 400);

        let gain_after_silence = processor.current_gain_db();

        assert!(
            (gain_after_silence - gain_before_silence).abs() < 0.01,
            "expected gain held during silence: before={gain_before_silence}, after={gain_after_silence}"
        );
    }

    #[test]
    fn deadband_holds_target_for_small_changes() {
        let mut processor = AudioProcessor::new(SR);

        run_for(&mut processor, 0.02, 1024, 400);

        let target_before = processor.target_gain_db;

        // Move the detector through small changes that remain inside the
        // ±1 dB target deadband.
        run_for(&mut processor, 0.0202, 1024, 40);

        assert!(
            (processor.target_gain_db - target_before).abs() < 0.10,
            "deadband failed to hold target: before={target_before}, after={}",
            processor.target_gain_db
        );
    }

    #[test]
    fn deadband_allows_meaningful_quiet_change() {
        let mut processor = AudioProcessor::new(SR);

        run_for(&mut processor, 0.02, 1024, 400);

        let target_before = processor.target_gain_db;

        run_for(&mut processor, 0.005, 1024, 100);

        assert!(
            processor.target_gain_db > target_before + 1.0,
            "meaningful quiet change did not increase target gain: before={target_before}, after={}",
            processor.target_gain_db
        );
    }

    #[test]
    fn deadband_allows_meaningful_loud_change() {
        let mut processor = AudioProcessor::new(SR);

        run_for(&mut processor, 0.02, 1024, 400);

        let target_before = processor.target_gain_db;

        run_for(&mut processor, 0.5, 1024, 100);

        assert!(
            processor.target_gain_db < target_before - 1.0,
            "meaningful loud change did not reduce target gain: before={target_before}, after={}",
            processor.target_gain_db
        );
    }

    #[test]
    fn peak_limiter_catches_sudden_transient() {
        let mut processor = AudioProcessor::new(SR);

        let mut left = tone(0.01, 1024);
        let mut right = tone(0.01, 1024);

        left[512] = 1.0;
        right[512] = 1.0;

        processor.process_stereo(&mut left, &mut right);

        let peak = left
            .iter()
            .chain(right.iter())
            .fold(0.0f32, |m, s| m.max(s.abs()));

        assert!(peak <= 1.0, "limiter allowed peak above unity: {peak}");
    }

    #[test]
    fn limiter_respects_ceiling_after_quiet_audio() {
        let mut processor = AudioProcessor::new(SR);

        run_for(&mut processor, 0.005, 1024, 400);

        let ceiling = 10.0_f32.powf(
            AudioProcessor::LIMITER_CEILING_DB / 20.0
        );

        for n in [64, 128, 256, 512, 1024, 2048] {
            let mut left = vec![0.01; n];
            let mut right = vec![0.01; n];

            left[n / 2] = 1.0;
            right[n / 2] = -1.0;

            processor.process_stereo(&mut left, &mut right);

            let peak = left.iter().chain(right.iter())
                .fold(0.0f32, |m, s| m.max(s.abs()));

            assert!(
                peak <= ceiling + 1e-6,
                "Buffer {n}: peak {peak} exceeded ceiling {ceiling}"
            );
        }
    }

    #[test]
    fn deadband_returns_gain_to_neutral() {
        let normal = 10.0_f32.powf(
            AudioProcessor::TARGET_DB / 20.0
        );

        for amplitude in [0.02_f32, 0.5_f32] {
            let mut processor = AudioProcessor::new(SR);

            run_for(&mut processor, amplitude, 1024, 400);

            assert!(processor.current_gain_db.abs() > 5.0);

            run_for(&mut processor, normal, 1024, 200);

            assert!(
                processor.target_gain_db.abs() < 0.01,
                "Stale target gain: {}",
                processor.target_gain_db
            );

            assert!(
                processor.current_gain_db.abs() < 0.1,
                "Gain failed to recover: {}",
                processor.current_gain_db
            );
        }
    }

    #[test]
    fn loudness_recovers_after_sudden_increase() {
        for n in [128, 256, 512, 1024, 2048] {
            let mut processor = AudioProcessor::new(SR);

            run_for(&mut processor, 0.02, 1024, 400);

            let buffers = (SR * 0.2 / n as f32).ceil() as usize;
            let mut output_db = 0.0;

            for _ in 0..buffers {
                let mut left = vec![0.5; n];
                let mut right = vec![0.5; n];

                processor.process_stereo(&mut left, &mut right);
                output_db = AudioProcessor::rms_db(&left);
            }

            assert!(
                (output_db - AudioProcessor::TARGET_DB).abs() <= 2.0,
                "Buffer {n}: output did not recover: {output_db} dB; detector={:.3} dB; target_gain={:.3} dB; current_gain={:.3} dB; limiter_gain={:.3} dB",
                processor.detector_db,
                processor.target_gain_db,
                processor.current_gain_db,
                processor.limiter_gain_db
            );
        }
    }

    #[test]
    fn silent_buffer_stays_silent() {
        let mut processor = AudioProcessor::new(SR);

        let mut left = vec![0.0; 1024];
        let mut right = vec![0.0; 1024];

        processor.process_stereo(&mut left, &mut right);

        assert!(left.iter().all(|s| *s == 0.0));
        assert!(right.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn empty_buffer_does_not_panic() {
        let mut processor = AudioProcessor::new(SR);

        let mut left = Vec::new();
        let mut right = Vec::new();

        processor.process_stereo(&mut left, &mut right);
    }

    #[test]
    fn mismatched_channel_lengths_process_shared_length() {
        let mut processor = AudioProcessor::new(SR);

        let mut left = tone(0.02, 1024);
        let mut right = tone(0.02, 512);

        processor.process_stereo(&mut left, &mut right);

        assert!(left[..512].iter().any(|s| *s != 0.02));
        assert!(left[512..].iter().all(|s| *s == 0.02));
    }
}

#[cfg(test)]
mod invalid_pcm_tests {
    use super::AudioProcessor;

    #[test]
    fn bad_pcm_matches_zero_replacement_and_recovers() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, -1.0e20] {
            let mut a = AudioProcessor::new(48000.0);
            let mut b = AudioProcessor::new(48000.0);
            for block in 0..502 {
                let mut l = [0.025f32;480];
                let mut r = [-0.02f32;480];
                let mut x = l;
                let mut y = r;
                if block==1 { l[0]=bad; r[479]=bad; x[0]=0.0; y[479]=0.0; }
                a.process_stereo(&mut l,&mut r);
                b.process_stereo(&mut x,&mut y);
                assert!(l.iter().chain(r.iter()).all(|v|v.is_finite() && v.abs() <= 0.89127));
                assert_eq!(l,x); assert_eq!(r,y);
                assert!(a.current_gain_db().is_finite() && a.limiter_gain_db().is_finite());
                if block==501 { assert!(l.iter().any(|v|v.abs()>0.001)); }
            }
        }
    }

    #[test]
    fn clean_preserves_valid_float_headroom() {
        let mut l = [1.5,-2.0,f32::NAN];
        let mut r = [0.0,0.5,f32::INFINITY];
        AudioProcessor::clean_samples(&mut l,&mut r);
        assert_eq!(l,[1.5,-2.0,0.0]); assert_eq!(r,[0.0,0.5,0.0]);
    }
}

#[cfg(test)]
mod transition_tests {
    use super::AudioProcessor;

    fn render(p: &mut AudioProcessor, rate: usize, block: usize, db: f32, ms: usize) -> f32 {
        let count = rate * ms / 1000;
        let peak = 2.0_f32.sqrt() * 10.0_f32.powf(db / 20.0);
        let mut energy = 0.0;
        for offset in (0..count).step_by(block) {
            let mut l: Vec<f32> = (offset..count.min(offset+block)).map(|i|
                peak * (std::f32::consts::TAU * 1000.0 * i as f32 / rate as f32).sin()).collect();
            let mut r = l.clone();
            p.process_stereo(&mut l, &mut r);
            assert_eq!(l, r);
            energy += l.iter().map(|s| s*s).sum::<f32>();
        }
        10.0 * (energy / count as f32).log10()
    }

    #[test]
    fn direct_and_paused_loud_returns() {
        for rate in [44100,48000] {
            for n in [128,480,512,1024] {
                for pause in [0,300,2000] {
                    let mut p = AudioProcessor::new(rate as f32);
                    render(&mut p, rate, n, -42.0, 2000);
                    assert!(p.current_gain_db() > 10.0);
                    if pause > 0 { render(&mut p,rate,n,f32::NEG_INFINITY,pause); }
                    let out = render(&mut p,rate,n,-10.0,20);
                    assert!(out <= -9.0, "{rate} {n} {pause} {out}");
                }
            }
        }
    }

    #[test]
    fn quiet_opening_and_second_loud_return() {
        for rate in [44100,48000] {
            for n in [128,480,512,1024] {
                for level in [-36.0,-28.0] {
                    let mut p = AudioProcessor::new(rate as f32);
                    render(&mut p,rate,n,-10.0,1500);
                    let mut control=p;
                    let out=render(&mut p,rate,n,level,100);
                    assert!(out >= level-4.0 && out <= level+0.5, "{rate} {n} {out}");
                    render(&mut control,rate,n,level,100);
                    control.recovery_db=0.0;
                    let expected=render(&mut control,rate,n,-10.0,20);
                    let actual=render(&mut p,rate,n,-10.0,20);
                    assert!((actual-expected).abs()<0.01);
                }
            }
        }
    }
}

#[cfg(test)]
mod dialogue_curve_tests {
    use super::AudioProcessor;

    // 1 kHz stereo tone at an RMS level in dBFS; returns output RMS in dBFS.
    fn render(p: &mut AudioProcessor, block: usize, db: f32, samples: usize) -> f32 {
        let peak = 2.0_f32.sqrt() * 10.0_f32.powf(db / 20.0);
        let mut energy = 0.0;
        for offset in (0..samples).step_by(block) {
            let mut l: Vec<f32> = (offset..samples.min(offset + block)).map(|i|
                peak * (std::f32::consts::TAU * 1000.0 * i as f32 / 48000.0).sin()).collect();
            let mut r = l.clone();
            p.process_stereo(&mut l, &mut r);
            assert!(l.iter().all(|s| s.is_finite()));
            assert_eq!(l, r, "identical input channels should stay matched");
            energy += l.iter().map(|s| s * s).sum::<f32>();
        }
        10.0 * (energy / samples as f32).log10()
    }

    #[test]
    fn dips_inside_a_loud_passage_stay_quieter() {
        for block in [128, 480, 512, 1024] {
            let mut p = AudioProcessor::new(48000.0);
            render(&mut p, block, -10.0, 96000);
            let (mut loud, mut dip) = (0.0, 0.0);
            for _ in 0..5 {
                loud = render(&mut p, block, -10.0, 4800);
                dip = render(&mut p, block, -22.0, 4800);
            }
            assert!(loud.is_finite() && dip.is_finite(), "both output levels must be finite");
            assert!(loud - dip >= 9.0, "block {block}: contrast {:.2}", loud - dip);
        }
    }
    #[test]
    fn quiet_tone_level_returns_promptly_after_loud() {
        for block in [128, 480, 512, 1024] {
            for level in [-36.0, -28.0] {
                let mut p = AudioProcessor::new(48000.0);
                render(&mut p, block, -10.0, 96000);
                let out = render(&mut p, block, level, 4800);
                println!("block {block}, {level} dB: first 100 ms {:+.2} dB", out - level);
                assert!(out - level >= -1.5 && out - level <= 0.5,
                    "block {block}, level {level}: {:+.2}", out - level);
            }
        }
    }

    #[test]
    fn mixed_block_after_short_dip_limits_peak_and_rms_rise() {
        // Unmodified 1.0.1 reference levels in dBFS, measured with
        // the same phase resets, gain history and callback alignment.
        for (hz, offset, dip_frames, dip_db, rms_ref, peak_ref) in [
            (1000.0, 1, 480, -36.0, -29.99, -20.90),
            (100.0, 128, 768, -30.0, -31.08, -26.58),
        ] {
            let mut samples = vec![0.0_f32; offset];
            for (db, frames) in [(-10.0_f32, 24000), (dip_db, dip_frames), (-21.0, 4800)] {
                let peak = 2.0_f32.sqrt() * 10.0_f32.powf(db / 20.0);
                samples.extend((0..frames).map(|i|
                    peak * (std::f32::consts::TAU * hz * i as f32 / 48000.0).sin()));
            }
            let mut p = AudioProcessor::new(48000.0);
            for block in samples.chunks_mut(512) {
                let mut right = block.to_vec();
                p.process_stereo(block, &mut right);
            }
            let tail = &samples[samples.len() - 4800..];
            let rms = AudioProcessor::rms_db(&tail[..960]);
            let peak = 20.0 * tail[..2400].iter().map(|x| x.abs()).fold(0.0, f32::max).log10();
            assert!((rms - rms_ref).abs() <= 1.0, "{hz} Hz, 20 ms RMS {rms}");
            assert!((peak - peak_ref).abs() <= 1.0, "{hz} Hz, 50 ms peak {peak}");
        }
    }
}

#[cfg(test)]
mod preview_tests {
    use super::AudioProcessor;

    fn tone(ms: usize, hz: f32, db: f32) -> Vec<f32> {
        let amp = 2.0_f32.sqrt() * 10.0_f32.powf(db / 20.0);
        (0..ms*48).map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / 48000.0).sin()).collect()
    }

    fn play(input: &[f32], block: usize, preview: bool) -> Vec<f32> {
        let mut p = AudioProcessor::new(48000.0);
        let mut out = input.to_vec();
        for (i, chunk) in out.chunks_mut(block).enumerate() {
            let mut right = chunk.to_vec();
            let start = block*i + chunk.len();
            if preview && input.len() >= start+120 {
                let next: [[f32;2];120] = std::array::from_fn(|k| [input[start+k];2]);
                p.process_preview(chunk, &mut right, &next);
            } else {
                p.process_stereo(chunk, &mut right);
            }
            assert_eq!(chunk, right.as_slice());
            assert!(chunk.iter().all(|x| x.is_finite() && x.abs() <= 0.89127));
        }
        out
    }

    #[test]
    fn restores_soft_opening_without_flattening_repeated_dips() {
        let loud = tone(500, 440.0, -10.0);
        let mut speech = loud.clone();
        speech.extend(tone(150, 1000.0, -28.0));
        let mut alternating = loud.clone();
        for _ in 0..5 {
            alternating.extend(tone(100, 1000.0, -22.0));
            alternating.extend(tone(100, 1000.0, -10.0));
        }
        for block in [128,480,512,1024] {
            let out = play(&speech,block,true);
            let opening = AudioProcessor::rms_db(&out[loud.len()..loud.len()+4800]);
            assert!((opening + 28.0).abs() <= 1.0, "{block} opening {opening}");
            let out = play(&alternating,block,true);
            for pair in out[loud.len()..].chunks_exact(9600) {
                let contrast = AudioProcessor::rms_db(&pair[4800..]) - AudioProcessor::rms_db(&pair[..4800]);
                assert!(contrast >= 9.0, "{block} contrast {contrast}");
            }
        }
    }

    #[test]
    fn short_dips_do_not_lift_a_return() {
        for hz in [100.0,440.0,1000.0] {
            for db in [-36.0,-25.0] {
                let mut signal = tone(300,hz,-10.0);
                signal.extend(tone(10,hz,db));
                let pos = signal.len();
                signal.extend(tone(100,hz,-21.0));
                for block in [128,480,512,1024] {
                    let levels = |preview| {
                        let out = play(&signal,block,preview);
                        let peak = out[pos..pos+2400].iter().map(|v| v.abs()).fold(0.0,f32::max);
                        (AudioProcessor::rms_db(&out[pos..pos+960]),20.0*peak.log10())
                    };
                    let (rms,peak) = levels(true);
                    let (base,limit) = levels(false);
                    assert!(rms <= base+1.0 && peak <= limit+1.0, "{hz} {db} {block}: {rms} {peak}");
                }
            }
        }
    }

    #[test]
    fn steady_moderate_dip_keeps_its_contrast() {
        let mut signal = tone(500, 1000.0, -10.0);
        let start = signal.len();
        signal.extend(tone(100, 1000.0, -26.0));
        signal.extend(tone(100, 1000.0, -10.0));
        for block in [128, 480, 512, 1024] {
            let contrast = |preview| {
                let out = play(&signal, block, preview);
                AudioProcessor::rms_db(&out[start+4800..]) -
                    AudioProcessor::rms_db(&out[start..start+4800])
            };
            assert!(contrast(true) >= contrast(false) - 0.5, "block {block}");
        }
    }

    #[test]
    fn moderate_returns_after_silence_keep_level() {
        for level in [-19.0, -16.0, -13.0, -10.0] {
            let mut signal = tone(400, 440.0, -10.0);
            signal.extend([0.0; 14400]);
            let start = signal.len();
            signal.extend(tone(100, 440.0, level));
            for block in [128, 480, 512, 1024] {
                let measure = |preview| {
                    let out = play(&signal, block, preview);
                    let peak = out[start..start+2400].iter().map(|v| v.abs()).fold(0.0, f32::max);
                    (AudioProcessor::rms_db(&out[start..start+960]), 20.0*peak.log10())
                };
                let (rms, peak) = measure(true);
                let (base, limit) = measure(false);
                assert!(rms <= base + 1.0 && peak <= limit + 1.0, "{block} {level}");
            }
        }
    }

    #[test]
    fn tonal_return_across_block_boundaries() {
        for shift in [0, 32, 64, 96, 127] {
            for duration in [7, 16, 45] {
                let mut signal = vec![0.0; shift];
                signal.extend(tone(300, 440.0, -10.0));
                signal.extend(tone(duration, 440.0, -30.0));
                let start = signal.len();
                signal.extend(tone(100, 440.0, -21.0));
                let peak = |preview| {
                    let out = play(&signal, 128, preview);
                    let top = out[start..start+2400].iter().map(|v| v.abs()).fold(0.0, f32::max);
                    20.0 * top.log10()
                };
                assert!(peak(true) <= peak(false) + 1.0, "{shift} {duration}");
            }
        }
    }

    #[test]
    fn silent_queue_gap_preserves_only_the_armed_opening() {
        let mut processor = AudioProcessor::new(48000.0);
        let loud = tone(510, 440.0, -10.0);
        for i in (0..24000).step_by(480) {
            let mut left = loud[i..i+480].to_vec();
            let mut right = left.clone();
            let next: [[f32; 2]; 120] = std::array::from_fn(|j| [loud[i+480+j]; 2]);
            processor.process_preview(&mut left, &mut right, &next);
        }
        let armed = processor.opening.remaining;
        assert!(armed > 0);
        for _ in 0..30 {
            processor.process_stereo(&mut [0.0;480], &mut [0.0;480]);
        }
        assert_eq!(processor.opening.remaining, armed);
        assert_eq!(processor.opening.mix, 0.0);
        let mut expired = processor;
        for _ in 0..171 {
            expired.process_stereo(&mut [0.0;480], &mut [0.0;480]);
        }
        assert_eq!(expired.opening.remaining, 0);
        let signal = tone(110, 1000.0, -28.0);
        let mut out = signal[..4800].to_vec();
        for (i, left) in out.chunks_mut(480).enumerate() {
            let next: [[f32; 2]; 120] = std::array::from_fn(|j| [signal[(i+1)*480+j]; 2]);
            let mut right = left.to_vec();
            processor.process_preview(left, &mut right, &next);
            assert_eq!(left, right.as_slice());
        }
        assert!((AudioProcessor::rms_db(&out) + 28.0).abs() <= 1.0);
    }

    #[test]
    fn missing_preview_never_carries_a_mix_into_a_loud_return() {
        for level in [-19.0, -16.0, -13.0, -10.0] {
            let mut p = AudioProcessor::new(48000.0);
            p.current_gain_db = -10.0;
            p.opening.remaining = 7680;
            p.opening.mix = 1.0;
            p.process_stereo(&mut [0.0;480], &mut [0.0;480]);
            let mut baseline = p;
            baseline.opening = Default::default();
            let signal = tone(30, 440.0, level);
            let render = |mut controller: AudioProcessor| {
                let mut left = signal[..960].to_vec();
                let mut right = left.clone();
                let next: [[f32; 2]; 120] = std::array::from_fn(|j| [signal[960+j]; 2]);
                controller.process_preview(&mut left, &mut right, &next);
                let peak = left.iter().map(|x| x.abs()).fold(0.0, f32::max);
                (AudioProcessor::rms_db(&left), 20.0*peak.log10())
            };
            let (rms,peak) = render(p);
            let (reference,limit) = render(baseline);
            assert!(rms <= reference+1.0 && peak <= limit+1.0, "{level}");
        }
    }
}
