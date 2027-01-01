use anyhow::Result;
use rtrb::{Consumer, Producer, RingBuffer, PushError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::neural_engine::NeuralEngine;

pub const FRAME_SIZE: usize = 480;
const QUEUE_CAPACITY: usize = 16;
const RECOVERY_WARMUP_FRAMES: usize = 10;
const RECOVERY_RETRY_MS: u64 = 500;

pub struct AudioFrame {
    pub sequence: u64,
    pub samples: [[f32; 2]; FRAME_SIZE],
}

pub struct NeuralWorker {
    pub input: Producer<AudioFrame>,
    pub output: Consumer<AudioFrame>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl NeuralWorker {
    pub fn new() -> Result<Self> {
        Self::new_with_telemetry(None)
    }

    pub fn new_with_telemetry(
        telemetry: Option<
            Arc<[std::sync::atomic::AtomicU64; 12]>
        >,
    ) -> Result<Self> {
        let (input, mut receiver) =
            RingBuffer::<AudioFrame>::new(QUEUE_CAPACITY);

        let (mut sender, output) =
            RingBuffer::<AudioFrame>::new(QUEUE_CAPACITY);

        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);

        let (ready_tx, ready_rx) =
            std::sync::mpsc::sync_channel(1);

        let thread = thread::Builder::new()
            .name("onevolume-neural".into())
            .spawn(move || {
                let mut engine = match NeuralEngine::new() {
                    Ok(engine) => engine,
                    Err(error) => {
                        let _ = ready_tx.send(
                            Err(error.to_string())
                        );
                        return;
                    }
                };

                if ready_tx.send(Ok(())).is_err() {
                    return;
                }

                let mut expected_sequence = 0u64;
                let mut needs_reset = false;
                let mut warmup_remaining = 0usize;
                let mut retry_after = std::time::Instant::now();

                let mut processed = 0u64;
                let mut eligible_frames = 0u64;
                let mut boosted_frames = 0u64;
                let mut attenuated_frames = 0u64;

                while !worker_stop.load(Ordering::Acquire) {
                    let frame = match receiver.pop() {
                        Ok(frame) => frame,
                        Err(_) => {
                            thread::sleep(
                                Duration::from_micros(250)
                            );
                            continue;
                        }
                    };

                    // Missing input invalidates recurrent model
                    // state. Rebuild only on the worker thread.
                    if needs_reset
                        || frame.sequence != expected_sequence
                    {
                        if std::time::Instant::now() < retry_after {
                            needs_reset = true;
                            continue;
                        }

                        retry_after = std::time::Instant::now()
                            + Duration::from_millis(RECOVERY_RETRY_MS);

                        match NeuralEngine::new() {
                            Ok(new_engine) => {
                                engine = new_engine;
                                needs_reset = false;
                                warmup_remaining =
                                    RECOVERY_WARMUP_FRAMES;
                            }
                            Err(error) => {
                                needs_reset = true;
                                eprintln!(
                                    "OneVolume neural recovery failed: {error}"
                                );
                                continue;
                            }
                        }
                    }

                    expected_sequence =
                        frame.sequence.wrapping_add(1);

                    let mut result = AudioFrame {
                        sequence: frame.sequence,
                        samples: [[0.0; 2]; FRAME_SIZE],
                    };

                    if engine.process_frame(
                        &frame.samples,
                        &mut result.samples,
                    ).is_err() {
                        needs_reset = true;
                        retry_after = std::time::Instant::now()
                            + Duration::from_millis(RECOVERY_RETRY_MS);

                        eprintln!(
                            "OneVolume neural inference failed; recovering"
                        );

                        continue;
                    }

                    if let Some(stats) = telemetry.as_ref() {
                        let (speech, background, correction, eligible) =
                            engine.balance_diagnostics();

                        processed += 1;
                        eligible_frames += eligible as u64;
                        boosted_frames += (correction > 0.5) as u64;
                        attenuated_frames += (correction < -0.5) as u64;

                        // Publish once per second of processed audio.
                        if processed % 100 == 0 {
                            let values = [
                                speech.to_bits() as u64,
                                background.to_bits() as u64,
                                correction.to_bits() as u64,
                                eligible_frames,
                                boosted_frames,
                                attenuated_frames,
                            ];

                            for (counter, value) in
                                stats[6..12].iter().zip(values)
                            {
                                counter.store(value, Ordering::Relaxed);
                            }

                            stats[5].store(processed, Ordering::Release);
                        }
                    }

                    // Do not publish startup transients
                    // or misaligned audio following a reset.
                    if warmup_remaining > 0 {
                        warmup_remaining -= 1;
                        continue;
                    }

                    loop {
                        if worker_stop.load(Ordering::Acquire) {
                            return;
                        }

                        match sender.push(result) {
                            Ok(()) => break,
                            Err(PushError::Full(frame)) => {
                                result = frame;
                                thread::sleep(
                                    Duration::from_micros(250)
                                );
                            }
                        }
                    }
                }
            })?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                input,
                output,
                stop,
                thread: Some(thread),
            }),
            result => {
                stop.store(true, Ordering::Release);
                let _ = thread.join();
                anyhow::bail!(
                    "Neural initialization failed: {result:?}"
                );
            }
        }
    }
}

impl Drop for NeuralWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);

        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn worker_processes_ordered_frames() {
        let mut worker = NeuralWorker::new().unwrap();
        let start = Instant::now();
        let mut peak = 0.0_f32;

        for sequence in 0..300_u64 {
            let mut frame = AudioFrame {
                sequence,
                samples: [[0.0; 2]; FRAME_SIZE],
            };

            for i in 0..FRAME_SIZE {
                let t = (sequence as usize * FRAME_SIZE + i)
                    as f32 / 48000.0;

                frame.samples[i] = [
                    0.1 * (t * 754.0).sin(),
                    0.08 * (t * 1508.0).sin(),
                ];
            }

            assert!(worker.input.push(frame).is_ok());

            let deadline =
                Instant::now() + Duration::from_secs(2);

            let result = loop {
                if let Ok(frame) = worker.output.pop() {
                    break frame;
                }

                assert!(
                    Instant::now() < deadline,
                    "Worker response timeout"
                );

                thread::sleep(Duration::from_micros(100));
            };

            assert_eq!(result.sequence, sequence);

            for sample in result.samples.iter().flatten() {
                assert!(sample.is_finite());
                peak = peak.max(sample.abs());
            }
        }

        assert!(peak > 0.001);

        println!("Frames processed: 300");
        println!("Sequence errors: 0");
        println!("Output peak: {peak:.6}");
        println!("Elapsed: {:.3} seconds",
            start.elapsed().as_secs_f64());

        drop(worker);
        println!("Worker shutdown successful");
    }

    #[test]
    fn worker_recovers_after_sequence_gap() {
        let mut worker = NeuralWorker::new().unwrap();

        let first = AudioFrame {
            sequence: 0,
            samples: [[0.01; 2]; FRAME_SIZE],
        };

        assert!(worker.input.push(first).is_ok());

        // Simulate missing frames 1 through 19.
        for sequence in 20..=32u64 {
            let frame = AudioFrame {
                sequence,
                samples: [[0.02; 2]; FRAME_SIZE],
            };

            assert!(worker.input.push(frame).is_ok());
        }

        // Frames 20-29 are recovery warmup and must
        // not be published to the playback thread.
        for expected in [0, 30, 31, 32] {
            let deadline =
                Instant::now() + Duration::from_secs(10);

            let result = loop {
                if let Ok(frame) = worker.output.pop() {
                    break frame;
                }

                assert!(
                    Instant::now() < deadline,
                    "Neural recovery timeout"
                );

                thread::sleep(Duration::from_micros(100));
            };

            assert_eq!(result.sequence, expected);

            assert!(result.samples.iter().flatten()
                .all(|sample| sample.is_finite()));
        }

        assert!(worker.output.pop().is_err());

        println!("Neural sequence-gap recovery passed");
        println!("Recovery warmup verified");
    }

    #[test]
    fn worker_shuts_down_with_full_output_queue() {
        let mut worker = NeuralWorker::new().unwrap();

        for sequence in 0..32_u64 {
            let mut frame = AudioFrame {
                sequence,
                samples: [[0.01; 2]; FRAME_SIZE],
            };

            let deadline =
                Instant::now() + Duration::from_secs(2);

            loop {
                match worker.input.push(frame) {
                    Ok(()) => break,
                    Err(PushError::Full(returned)) => {
                        frame = returned;
                        assert!(Instant::now() < deadline);
                        thread::sleep(Duration::from_micros(100));
                    }
                }
            }
        }

        thread::sleep(Duration::from_millis(100));

        assert_eq!(worker.output.slots(), QUEUE_CAPACITY);

        let start = Instant::now();
        drop(worker);

        println!("Full-queue shutdown: {:.3} ms",
            start.elapsed().as_secs_f64() * 1000.0);
    }
}
