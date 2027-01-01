use anyhow::Result;
use super::neural_worker::{
    AudioFrame, NeuralWorker, FRAME_SIZE,
};

const MODEL_DELAY: usize = 1440;
const SCHEDULING_DELAY: usize = 2880;
const TOTAL_DELAY: usize = MODEL_DELAY + SCHEDULING_DELAY;

pub struct NeuralStream {
    worker: NeuralWorker,
    input: [[f32; 2]; FRAME_SIZE],
    position: usize,
    sequence: u64,
    pending: Option<AudioFrame>,
    current: Option<AudioFrame>,
    dry_delay: Vec<[f32; 2]>,
    dry_position: usize,
    blend: f32,
    fade_out: bool,
    failed: bool,
    bypassed: bool,
    received: u64,
    submitted: u64,
    dropped: u64,
    fallback: u64,
}

impl NeuralStream {
    pub fn new() -> Result<Self> {
        Self::new_with_telemetry(None)
    }

    pub fn new_with_telemetry(
        telemetry: Option<
            std::sync::Arc<
                [std::sync::atomic::AtomicU64; 12]
            >
        >,
    ) -> Result<Self> {
        Ok(Self {
            worker: NeuralWorker::new_with_telemetry(telemetry)?,
            input: [[0.0; 2]; FRAME_SIZE],
            position: 0,
            sequence: 0,
            pending: None,
            current: None,
            dry_delay: vec![[0.0; 2]; TOTAL_DELAY],
            dry_position: 0,
            blend: 0.0,
            fade_out: false,
            failed: false,
            bypassed: false,
            received: 0,
            submitted: 0,
            dropped: 0,
            fallback: 0,
        })
    }

    fn invalidate_neural_frames(&mut self) {
        // Keep sequence numbers ahead of all previously
        // submitted frames, including queued worker output.
        self.sequence +=
            (SCHEDULING_DELAY / FRAME_SIZE) as u64 + 1;

        self.position = 0;
        self.input.fill([0.0; 2]);
        self.pending = None;
        self.current = None;
        self.blend = 0.0;
        self.fade_out = false;
    }

    pub fn disable(&mut self) {
        if !self.bypassed {
            self.invalidate_neural_frames();
            self.bypassed = true;
        }
    }

    pub fn resume(&mut self) {
        if self.bypassed {
            self.invalidate_neural_frames();
            self.failed = false;
            self.bypassed = false;
        }
    }

    pub fn reset_for_rate_change(&mut self) {
        self.disable();

        // Samples from the previous graph rate cannot
        // be reused on the new audio timeline.
        self.dry_delay.fill([0.0; 2]);
        self.dry_position = 0;
    }

    pub fn is_bypassed(&self) -> bool {
        self.bypassed
    }

    pub fn delay_samples(&self) -> usize {
        TOTAL_DELAY
    }

    pub fn statistics(&self) -> (u64, u64, u64) {
        (self.submitted, self.dropped, self.fallback)
    }

    pub fn live_statistics(&self) -> [u64; 5] {
        [
            self.submitted,
            self.received,
            self.dropped,
            self.fallback,
            (self.failed || self.bypassed) as u64,
        ]
    }

    fn select_output(&mut self) {
        self.current = None;
        self.fade_out = false;

        if self.bypassed {
            // Drain obsolete output with bounded RT work.
            for _ in 0..17 {
                if self.worker.output.pop().is_err() {
                    break;
                }
            }
            return;
        }

        let scheduling_frames =
            (SCHEDULING_DELAY / FRAME_SIZE) as u64;

        let Some(expected) =
            self.sequence.checked_sub(scheduling_frames)
        else {
            return;
        };

        if self.failed {
            self.fallback += 1;
            return;
        }

        // Bounded work: never wait for the worker.
        for _ in 0..17 {
            let frame = match self.pending.take() {
                Some(frame) => frame,
                None => match self.worker.output.pop() {
                    Ok(frame) => frame,
                    Err(_) => break,
                },
            };

            if frame.sequence < expected {
                continue;
            }

            if frame.sequence == expected {
                self.current = Some(frame);
                self.received += 1;
            } else {
                self.pending = Some(frame);
            }

            break;
        }

        if self.current.is_none() {
            self.fallback += 1;
        } else {
            // Check whether the following frame is
            // already available without waiting.
            if self.pending.is_none() {
                self.pending = self.worker.output.pop().ok();
            }

            self.fade_out = !matches!(
                self.pending.as_ref(),
                Some(frame)
                    if frame.sequence
                        == expected.wrapping_add(1)
            );
        }
    }

    /// Accepts arbitrary stereo buffer lengths at 48 kHz.
    /// No waiting, allocation or inference in this method.
    pub fn process_stereo(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            if self.position == 0 {
                self.select_output();
            }

            let input = [
                if l.is_finite() { *l } else { 0.0 },
                if r.is_finite() { *r } else { 0.0 },
            ];

            let dry = self.dry_delay[self.dry_position];

            self.dry_delay[self.dry_position] = input;
            self.dry_position =
                (self.dry_position + 1) % TOTAL_DELAY;

            self.input[self.position] = input;

            let output = if let Some(frame) = &self.current {
                self.blend = (
                    self.blend + 1.0 / FRAME_SIZE as f32
                ).min(1.0);

                if self.fade_out {
                    // Five-millisecond fade to aligned
                    // native audio at the frame boundary.
                    let remaining =
                        FRAME_SIZE - 1 - self.position;

                    self.blend = self.blend.min(
                        remaining as f32 / 240.0
                    );
                }

                let wet = frame.samples[self.position];

                [
                    dry[0] + self.blend * (wet[0] - dry[0]),
                    dry[1] + self.blend * (wet[1] - dry[1]),
                ]
            } else {
                self.blend = 0.0;
                dry
            };

            *l = output[0];
            *r = output[1];

            self.position += 1;

            if self.position == FRAME_SIZE {
                if !self.failed && !self.bypassed {
                    let frame = AudioFrame {
                        sequence: self.sequence,
                        samples: self.input,
                    };

                    if self.worker.input.push(frame).is_ok() {
                        self.submitted += 1;
                    } else {
                        self.dropped += 1;

                        // The worker detects the sequence gap
                        // and rebuilds its model state. Keep
                        // delayed native playback running.
                    }
                }

                self.sequence += 1;
                self.position = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_preserves_audio_and_exact_delay() {
        let mut stream = NeuralStream::new().unwrap();

        // Force fallback independently of worker timing.
        stream.failed = true;

        let delay = stream.delay_samples();
        assert_eq!(delay, 4320);

        let n = 16000;

        let original_left: Vec<f32> = (0..n)
            .map(|i| 0.1 * (i as f32 * 0.031).sin())
            .collect();

        let original_right: Vec<f32> = (0..n)
            .map(|i| 0.07 * (i as f32 * 0.057).cos())
            .collect();

        let mut left = original_left.clone();
        let mut right = original_right.clone();

        let sizes = [32, 64, 127, 256, 480, 512, 1024, 2048];
        let mut offset = 0;
        let mut block = 0;

        while offset < n {
            let end = (offset + sizes[block % sizes.len()])
                .min(n);

            stream.process_stereo(
                &mut left[offset..end],
                &mut right[offset..end],
            );

            offset = end;
            block += 1;
        }

        for i in 0..n {
            if i < delay {
                assert_eq!(left[i], 0.0);
                assert_eq!(right[i], 0.0);
            } else {
                assert_eq!(left[i], original_left[i - delay]);
                assert_eq!(right[i], original_right[i - delay]);
            }
        }

        println!("Fallback delay: {delay} samples");
        println!("Fallback latency: 90 ms");
        println!("Stereo reconstruction: exact");
        println!("Variable buffer sizes: passed");
    }

    #[test]
    fn internal_failure_preserves_playback_timeline() {
        let mut stream = NeuralStream::new().unwrap();
        let n = 9600;
        let split = 4800;

        let original_left: Vec<f32> = (0..n)
            .map(|i| 0.1 * (i as f32 * 0.031).sin())
            .collect();

        let original_right: Vec<f32> = (0..n)
            .map(|i| 0.07 * (i as f32 * 0.057).cos())
            .collect();

        let mut left = original_left.clone();
        let mut right = original_right.clone();

        stream.process_stereo(
            &mut left[..split],
            &mut right[..split],
        );

        // Simulate an internal processing failure.
        stream.failed = true;

        assert!(!stream.is_bypassed());

        stream.process_stereo(
            &mut left[split..],
            &mut right[split..],
        );

        let delay = stream.delay_samples();

        for i in split..n {
            assert_eq!(left[i], original_left[i - delay]);
            assert_eq!(right[i], original_right[i - delay]);
        }

        // Intentional bypass remains a separate state.
        stream.disable();
        assert!(stream.is_bypassed());
    }

    #[test]
    fn recovers_after_actual_queue_overload() {
        use std::time::{Duration, Instant};

        let mut stream = NeuralStream::new().unwrap();
        let delay = stream.delay_samples();
        let mut offset = 0usize;
        let mut fallback_samples = 0usize;

        let signal = |i: usize| -> [f32; 2] {
            [
                0.1 * (i as f32 * 0.031).sin(),
                0.07 * (i as f32 * 0.057).cos(),
            ]
        };

        let mut process_frame = |stream: &mut NeuralStream| {
            let mut left = [0.0_f32; 480];
            let mut right = [0.0_f32; 480];

            for i in 0..480 {
                let sample = signal(offset + i);
                left[i] = sample[0];
                right[i] = sample[1];
            }

            stream.process_stereo(&mut left, &mut right);

            let wet = stream.current.is_some();

            for i in 0..480 {
                assert!(left[i].is_finite());
                assert!(right[i].is_finite());

                if !wet {
                    let expected = if offset + i >= delay {
                        signal(offset + i - delay)
                    } else {
                        [0.0; 2]
                    };

                    assert_eq!(left[i], expected[0]);
                    assert_eq!(right[i], expected[1]);

                    fallback_samples += 1;
                }
            }

            offset += 480;
            wet
        };

        // Submit audio faster than real time until
        // the input queue actually overflows.
        for _ in 0..2048 {
            process_frame(&mut stream);

            if stream.dropped > 0 {
                break;
            }
        }

        assert!(
            stream.dropped > 0,
            "Stress test did not trigger overload"
        );

        println!("Queue overload successfully triggered");
        println!("Dropped frames: {}", stream.dropped);

        assert!(!stream.failed);
        assert!(!stream.is_bypassed());

        let recovery_start = Instant::now();
        let mut consecutive_wet = 0usize;

        // Restore normal playback speed.
        for _ in 0..600 {
            std::thread::sleep(
                Duration::from_millis(10)
            );

            if process_frame(&mut stream) {
                consecutive_wet += 1;
            } else {
                consecutive_wet = 0;
            }

            if consecutive_wet >= 50 {
                break;
            }
        }

        drop(process_frame);

        println!(
            "Recovery validation: {:.2} ms",
            recovery_start.elapsed().as_secs_f64() * 1000.0
        );

        println!("Consecutive wet frames: {consecutive_wet}");
        println!("Verified fallback samples: {fallback_samples}");
        println!("Total dropped frames: {}", stream.dropped);
        println!("Permanent failure: {}", stream.failed);

        assert!(consecutive_wet >= 50);
        assert!(fallback_samples > 0);
        assert!(!stream.failed);
        assert!(!stream.is_bypassed());
    }

    #[test]
    fn missing_next_frame_fades_to_aligned_native_audio() {
        let mut stream = NeuralStream::new().unwrap();

        stream.sequence = 6;
        stream.blend = 1.0;
        stream.dry_delay.fill([0.1, -0.05]);

        // Simulate one available neural frame,
        // followed by a missing frame.
        stream.pending = Some(AudioFrame {
            sequence: 0,
            samples: [[0.3, -0.15]; FRAME_SIZE],
        });

        let mut left = [0.1_f32; FRAME_SIZE];
        let mut right = [-0.05_f32; FRAME_SIZE];

        stream.process_stereo(&mut left, &mut right);

        assert!(stream.fade_out);
        assert!((left[0] - 0.3).abs() < 1e-6);
        assert_eq!(left[FRAME_SIZE - 1], 0.1);
        assert_eq!(right[FRAME_SIZE - 1], -0.05);
        assert_eq!(stream.blend, 0.0);

        for i in 1..FRAME_SIZE {
            assert!((left[i] - left[i - 1]).abs() < 0.001);
            assert!((right[i] + left[i] * 0.5).abs() < 1e-6);
        }

        left.fill(0.1);
        right.fill(-0.05);

        stream.process_stereo(&mut left, &mut right);

        assert!(stream.current.is_none());
        assert!(left.iter().all(|&x| x == 0.1));
        assert!(right.iter().all(|&x| x == -0.05));

        println!("Wet-to-dry transition passed");
        println!("Aligned native fallback preserved");
    }

    #[test]
    fn bypass_preserves_timeline_and_recovers() {
        use std::time::Duration;

        let mut stream = NeuralStream::new().unwrap();
        let delay = stream.delay_samples();

        let signal = |i: usize| {
            0.1 * (i as f32 * 0.031).sin()
        };

        let mut left: Vec<f32> =
            (0..4800).map(signal).collect();

        let mut right = left.clone();

        stream.process_stereo(&mut left, &mut right);

        let submitted = stream.submitted;

        stream.disable();

        assert!(stream.is_bypassed());

        // Deliberately toggle at a non-frame-aligned
        // position.
        let mut left: Vec<f32> =
            (4800..5317).map(signal).collect();

        let mut right = left.clone();

        stream.process_stereo(&mut left, &mut right);

        assert_eq!(stream.submitted, submitted);

        for i in 0..517 {
            let expected = signal(4800 + i - delay);
            assert_eq!(left[i], expected);
            assert_eq!(right[i], expected);
        }

        stream.resume();

        assert!(!stream.is_bypassed());
        assert!(!stream.failed);

        let mut left: Vec<f32> =
            (5317..5797).map(signal).collect();

        let mut right = left.clone();

        stream.process_stereo(&mut left, &mut right);

        // No obsolete neural frame may appear after
        // restarting.
        for i in 0..480 {
            let expected = signal(5317 + i - delay);
            assert_eq!(left[i], expected);
            assert_eq!(right[i], expected);
        }

        let mut consecutive_wet = 0;

        for frame in 0..600 {
            std::thread::sleep(
                Duration::from_millis(10)
            );

            let start = 5797 + frame * 480;

            let mut left: Vec<f32> =
                (start..start + 480).map(signal).collect();

            let mut right = left.clone();

            stream.process_stereo(&mut left, &mut right);

            assert!(left.iter().chain(right.iter())
                .all(|x| x.is_finite()));

            if stream.current.is_some() {
                consecutive_wet += 1;
            } else {
                consecutive_wet = 0;
            }

            if consecutive_wet >= 50 {
                break;
            }
        }

        assert!(consecutive_wet >= 50);
        assert!(!stream.failed);
        assert!(!stream.is_bypassed());

        println!("Bypass timeline preserved");
        println!("Neural processing recovered");
    }

    #[test]
    fn rate_change_discards_old_delayed_audio() {
        let mut stream = NeuralStream::new().unwrap();

        stream.dry_delay.fill([0.25, -0.25]);

        stream.reset_for_rate_change();

        assert!(stream.is_bypassed());
        assert_eq!(stream.dry_position, 0);

        assert!(stream.dry_delay.iter()
            .all(|x| *x == [0.0; 2]));

        stream.resume();

        let mut left = [0.1_f32; FRAME_SIZE];
        let mut right = [-0.1_f32; FRAME_SIZE];

        stream.process_stereo(&mut left, &mut right);

        assert!(left.iter().all(|&x| x == 0.0));
        assert!(right.iter().all(|&x| x == 0.0));
        assert!(!stream.is_bypassed());
    }

    #[test]
    fn streaming_preserves_silence() {
        let mut stream = NeuralStream::new().unwrap();

        let mut left = [0.0_f32; 1024];
        let mut right = [0.0_f32; 1024];

        for _ in 0..100 {
            stream.process_stereo(&mut left, &mut right);

            assert!(left.iter().all(|&x| x == 0.0));
            assert!(right.iter().all(|&x| x == 0.0));

            std::thread::sleep(
                std::time::Duration::from_millis(21)
            );
        }

        let (submitted, dropped, fallback) =
            stream.statistics();

        assert!(submitted > 0);

        println!("Submitted frames: {submitted}");
        println!("Dropped frames: {dropped}");
        println!("Fallback frames: {fallback}");
    }
}

#[cfg(test)]
mod continuous_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn continuous_neural_streaming() {
        let mut stream = NeuralStream::new().unwrap();
        let mut left = [0.0_f32; 512];
        let mut right = [0.0_f32; 512];

        let start = Instant::now();
        let mut peak = 0.0_f32;
        let mut wet_samples = 0_usize;

        for block in 0..500 {
            for i in 0..512 {
                let t = (block * 512 + i) as f32 / 48000.0;
                let envelope = (t * 19.0).sin().max(0.0);

                let speech = envelope * (
                    0.025 * (t * 754.0).sin()
                    + 0.015 * (t * 1508.0).sin()
                );

                left[i] = speech
                    + 0.12 * (t * 2764.6).sin();

                right[i] = speech
                    + 0.10 * (t * 3455.8).sin();
            }

            stream.process_stereo(&mut left, &mut right);

            if stream.current.is_some() {
                wet_samples += 1;
            }

            for &sample in left.iter().chain(right.iter()) {
                assert!(sample.is_finite());
                peak = peak.max(sample.abs());
            }

            let deadline = start + Duration::from_secs_f64(
                (block + 1) as f64 * 512.0 / 48000.0
            );

            if let Some(wait) =
                deadline.checked_duration_since(Instant::now())
            {
                std::thread::sleep(wait);
            }
        }

        let (submitted, dropped, fallback) =
            stream.statistics();

        println!("Playback duration: 5.333 seconds");
        println!("Submitted frames: {submitted}");
        println!("Dropped frames: {dropped}");
        println!("Fallback frames: {fallback}");
        println!("Neural-active blocks: {wet_samples}/500");
        println!("Output peak: {peak:.6}");
        println!("Permanent fallback: {}", stream.failed);

        assert_eq!(dropped, 0);
        assert!(!stream.failed);
        assert!(wet_samples > 400);
        assert!(peak > 0.001);
    }
}

impl Drop for NeuralStream {
    fn drop(&mut self) {
        eprintln!("========== NEURAL DIAGNOSTICS ==========");
        eprintln!("Submitted frames: {}", self.submitted);
        eprintln!("Dropped frames: {}", self.dropped);
        eprintln!("Fallback frames: {}", self.fallback);
        eprintln!("Permanent fallback: {}", self.failed);
        eprintln!("Final neural blend: {:.3}", self.blend);
        eprintln!("========================================");
    }
}
