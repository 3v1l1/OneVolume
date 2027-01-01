use anyhow::Result;
use super::neural::NeuralProcessor;
use super::neural_balance::NeuralBalance;

/// Combined neural estimation and automatic source balancing.
/// Designed to run on a dedicated audio worker.
pub struct NeuralEngine {
    processor: NeuralProcessor,
    balance: NeuralBalance,
    speech: [[f32; 2]; NeuralProcessor::FRAME_SIZE],
    background: [[f32; 2]; NeuralProcessor::FRAME_SIZE],
}

impl NeuralEngine {
    pub fn new() -> Result<Self> {
        Ok(Self {
            processor: NeuralProcessor::new()?,
            balance: NeuralBalance::new(),
            speech: [[0.0; 2]; NeuralProcessor::FRAME_SIZE],
            background: [[0.0; 2]; NeuralProcessor::FRAME_SIZE],
        })
    }

    pub fn delay_samples(&self) -> usize {
        self.processor.delay_samples()
    }

    pub fn balance_diagnostics(
        &self,
    ) -> (f32, f32, f32, bool) {
        self.balance.diagnostics()
    }

    pub fn process_frame(
        &mut self,
        input: &[[f32; 2]; NeuralProcessor::FRAME_SIZE],
        output: &mut [[f32; 2]; NeuralProcessor::FRAME_SIZE],
    ) -> Result<()> {
        self.processor.process_frame(
            input,
            &mut self.speech,
            &mut self.background,
        )?;

        self.balance.process_frame(
            &self.speech,
            &self.background,
            output,
        );

        anyhow::ensure!(
            output.iter().flatten().all(|x| x.is_finite()),
            "Non-finite neural engine output"
        );

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn combined_engine_benchmark() {
        let mut engine = NeuralEngine::new().unwrap();
        let mut input = [[0.0_f32; 2]; 480];
        let mut output = [[0.0_f32; 2]; 480];

        let mut times = Vec::with_capacity(3000);
        let mut peak = 0.0_f32;

        for frame in 0..3100 {
            for i in 0..480 {
                let t = (frame * 480 + i) as f32 / 48000.0;

                // Synthetic speech-like harmonic signal.
                let envelope =
                    (t * 19.0).sin().max(0.0);

                let voice = envelope * (
                    0.025 * (t * 754.0).sin()
                    + 0.015 * (t * 1508.0).sin()
                    + 0.010 * (t * 4524.0).sin()
                );

                // Louder stereo background.
                input[i][0] =
                    voice + 0.12 * (t * 2764.6).sin();

                input[i][1] =
                    voice + 0.10 * (t * 3455.8).sin();
            }

            let start = Instant::now();

            engine.process_frame(
                &input, &mut output
            ).unwrap();

            let elapsed =
                start.elapsed().as_secs_f64() * 1000.0;

            for sample in output.iter().flatten() {
                assert!(sample.is_finite());
                peak = peak.max(sample.abs());
            }

            if frame >= 100 {
                times.push(elapsed);
            }
        }

        times.sort_by(|a, b| a.total_cmp(b));

        let avg =
            times.iter().sum::<f64>() / times.len() as f64;

        let p99 = times[times.len() * 99 / 100];
        let worst = *times.last().unwrap();

        let misses =
            times.iter().filter(|&&t| t > 10.0).count();

        println!("Combined neural engine benchmark");
        println!("Channels: 2");
        println!("Sample rate: 48000 Hz");
        println!("Model delay: {} samples", engine.delay_samples());
        println!("Average: {avg:.3} ms");
        println!("P99: {p99:.3} ms");
        println!("Worst: {worst:.3} ms");
        println!("Frame budget: 10.000 ms");
        println!("Real-time speed: {:.1}x", 10.0 / avg);
        println!("Processing budget used: {:.2}%", avg * 10.0);
        println!("Deadline misses: {misses}/3000");
        println!("Output peak: {peak:.6}");

        assert!(avg < 10.0);
    }
}


#[cfg(test)]
mod reference_mix_tests {
    use super::*;
    use std::io::Read;

    fn db(ratio: f64) -> f64 {
        10.0 * ratio.max(1e-12).log10()
    }

    // Fit known speech and music references independently.
    fn fit(
        speech: &[[f32; 2]],
        music: &[[f32; 2]],
        output: &[[f32; 2]],
    ) -> Option<[f64; 6]> {
        let (mut ss, mut bb, mut sb) = (0.0, 0.0, 0.0);
        let (mut sy, mut by, mut yy) = (0.0, 0.0, 0.0);

        for i in 0..output.len() {
            for ch in 0..2 {
                let s = speech[i][ch] as f64;
                let b = music[i][ch] as f64;
                let y = output[i][ch] as f64;

                ss += s * s;
                bb += b * b;
                sb += s * b;
                sy += s * y;
                by += b * y;
                yy += y * y;
            }
        }

        let determinant = ss * bb - sb * sb;
        if determinant <= 1e-12
            || determinant <= 1e-6 * ss * bb
        {
            return None;
        }

        let a = (sy * bb - by * sb) / determinant;
        let b = (by * ss - sy * sb) / determinant;

        let residual = (
            yy - a * sy - b * by
        ).max(0.0);

        Some([
            ss, bb,
            a * a * ss,
            b * b * bb,
            residual, yy,
        ])
    }

    #[test]
    #[ignore = "Requires generated speech PCM on stdin"]
    fn known_speech_music_mix() {
        const WINDOW: usize = 9600;
        const FRAME: usize = 480;

        let case = std::env::var("ONEVOLUME_TEST_CASE")
            .unwrap_or_else(|_| "-32".to_string());

        let speech_target: f64 = match case.as_str() {
            "speech-only" => -20.0,
            "music-only" => -32.0,
            _ => case.parse().unwrap(),
        };

        let mut bytes = Vec::new();
        std::io::stdin().lock()
            .read_to_end(&mut bytes).unwrap();

        let natural = std::env::var(
            "ONEVOLUME_TEST_NATURAL"
        ).as_deref() == Ok("1");

        let external = std::env::var(
            "ONEVOLUME_TEST_EXTERNAL_ESTIMATE"
        ).as_deref() == Ok("1");

        assert!(!external || natural);

        let (speech_bytes, music_bytes, estimate_bytes) = if external {
            assert_eq!(bytes.len() % 20, 0);
            let count = bytes.len() / 20;

            (
                &bytes[..count * 4],
                &bytes[count * 4..count * 12],
                &bytes[count * 12..],
            )
        } else if natural {
            assert_eq!(bytes.len() % 12, 0);
            let (voice, music) =
                bytes.split_at(bytes.len() / 3);
            (voice, music, &[][..])
        } else {
            (&bytes[..], &[][..], &[][..])
        };

        let mono: Vec<f32> = speech_bytes.chunks_exact(4)
            .map(|b| f32::from_le_bytes(
                b.try_into().unwrap()
            ))
            .collect();

        let n = mono.len() / WINDOW * WINDOW;
        assert!(n >= 48000 * 3);

        let mut speech: Vec<[f32; 2]> =
            mono[..n].iter().map(|&x| [x; 2]).collect();

        let powers: Vec<f64> = mono[..n]
            .chunks_exact(WINDOW)
            .map(|w| {
                w.iter().map(|&x| {
                    (x as f64).powi(2)
                }).sum::<f64>() / WINDOW as f64
            })
            .collect();

        let max_power = powers.iter()
            .copied().fold(0.0_f64, f64::max);

        let active: Vec<usize> = powers.iter()
            .enumerate()
            .filter(|(_, p)| **p > max_power * 0.0625)
            .map(|(i, _)| i)
            .collect();

        assert!(!active.is_empty());

        let active_power = active.iter()
            .map(|&i| powers[i]).sum::<f64>()
            / active.len() as f64;

        let speech_scale =
            (10f64.powf(speech_target / 20.0)
            / active_power.sqrt()) as f32;

        for sample in speech.iter_mut().flatten() {
            *sample *= speech_scale;
        }

        // Stereo harmonic instrumental proxy.
        let mut music: Vec<[f32; 2]> = if natural {
            music_bytes.chunks_exact(8)
                .take(n)
                .map(|b| [
                    f32::from_le_bytes(
                        b[..4].try_into().unwrap()
                    ),
                    f32::from_le_bytes(
                        b[4..8].try_into().unwrap()
                    ),
                ])
                .collect()
        } else {
            (0..n).map(|i| {
                let t = i as f64 / 48000.0;
                let tone = |hz: f64| {
                    (std::f64::consts::TAU * hz * t).sin()
                };

                let rhythm = 0.7 + 0.3 * tone(2.0);

                let bass = 0.45 * tone(65.406);
                let chord = 0.25 * tone(130.813)
                    + 0.18 * tone(164.814)
                    + 0.15 * tone(195.998);

                [
                    ((bass + chord + 0.12 * tone(329.628))
                        * rhythm) as f32,
                    ((bass + chord + 0.12 * tone(391.995))
                        * rhythm) as f32,
                ]
            })
            .collect()
        };

        assert_eq!(music.len(), n);
        assert!(music.iter().flatten().all(|x| x.is_finite()));
        assert!(speech.iter().flatten().all(|x| x.is_finite()));

        let music_power = music.iter().flatten()
            .map(|&x| (x as f64).powi(2))
            .sum::<f64>() / (2 * n) as f64;

        assert!(music_power > 1e-12);

        let music_scale =
            (0.1 / music_power.sqrt()) as f32;

        for sample in music.iter_mut().flatten() {
            *sample *= music_scale;
        }

        let external_estimate: Vec<[f32; 2]> =
            estimate_bytes.chunks_exact(8)
                .map(|b| [
                    f32::from_le_bytes(
                        b[..4].try_into().unwrap()
                    ),
                    f32::from_le_bytes(
                        b[4..8].try_into().unwrap()
                    ),
                ])
                .collect();

        if external {
            assert_eq!(external_estimate.len(), n);
            assert!(external_estimate.iter().flatten()
                .all(|x| x.is_finite()));
        }

        let mut engine = NeuralEngine::new().unwrap();
        let delay = engine.delay_samples();

        let limit: f32 = std::env::var(
            "ONEVOLUME_TEST_LIMIT"
        ).unwrap_or_else(|_| "6".to_string())
            .parse().unwrap();

        engine.balance.set_test_correction_limit(limit);

        let candidate = std::env::var(
            "ONEVOLUME_TEST_PROJECTION"
        ).as_deref() == Ok("1");

        assert!(!(external && candidate));

        let mut candidate_balance = NeuralBalance::new();
        candidate_balance.set_test_correction_limit(limit);
        let mut speech_power = 0.0_f32;
        let mut background_power = 0.0_f32;
        let mut cross_power = 0.0_f32;
        let mut projection = 0.0_f32;

        if case == "music-only" {
            speech.fill([0.0; 2]);
        }

        if case == "speech-only" {
            music.fill([0.0; 2]);
        }

        let mut corrections = Vec::new();
        let mut rendered = Vec::new();
        let mut estimated_speech = Vec::new();

        // Process the mix and flush the model delay.
        for start in (0..n + delay).step_by(FRAME) {
            let mut input = [[0.0_f32; 2]; FRAME];
            let mut output = [[0.0_f32; 2]; FRAME];

            for i in 0..FRAME {
                if start + i < n {
                    for ch in 0..2 {
                        input[i][ch] =
                            speech[start + i][ch]
                            + music[start + i][ch];
                    }
                }
            }

            if external {
                for i in 0..FRAME {
                    engine.speech[i] = [0.0; 2];
                    engine.background[i] = [0.0; 2];

                    if let Some(j) = (start + i).checked_sub(delay) {
                        if j < n {
                            engine.speech[i] = external_estimate[j];

                            for ch in 0..2 {
                                engine.background[i][ch] =
                                    speech[j][ch]
                                    + music[j][ch]
                                    - engine.speech[i][ch];
                            }
                        }
                    }
                }

                candidate_balance.process_frame(
                    &engine.speech,
                    &engine.background,
                    &mut output,
                );
            } else {
                engine.process_frame(
                    &input, &mut output
                ).unwrap();
            }

            if candidate {
                let mut ss = 0.0_f32;
                let mut bb = 0.0_f32;
                let mut sb = 0.0_f32;

                for i in 0..FRAME {
                    for ch in 0..2 {
                        let v = engine.speech[i][ch];
                        let b = engine.background[i][ch];

                        ss += v * v;
                        bb += b * b;
                        sb += v * b;
                    }
                }

                let scale = 1.0 / (2 * FRAME) as f32;
                let alpha = 1.0 - (-0.01_f32 / 0.150).exp();

                speech_power += alpha
                    * (ss * scale - speech_power);

                background_power += alpha
                    * (bb * scale - background_power);

                cross_power += alpha
                    * (sb * scale - cross_power);

                let target = if speech_power > background_power
                    && speech_power > 1e-8
                {
                    (cross_power / speech_power)
                        .clamp(0.0, 1.0)
                } else {
                    0.0
                };

                projection += 0.1 * (target - projection);

                let mut adjusted_speech = engine.speech;
                let mut adjusted_background = engine.background;

                for i in 0..FRAME {
                    for ch in 0..2 {
                        let transfer =
                            projection * engine.speech[i][ch];

                        adjusted_speech[i][ch] += transfer;
                        adjusted_background[i][ch] -= transfer;
                    }
                }

                candidate_balance.process_frame(
                    &adjusted_speech,
                    &adjusted_background,
                    &mut output,
                );
            }

            if start >= delay && start - delay < n {
                let index = (start - delay) / WINDOW;

                if active.binary_search(&index).is_ok() {
                    corrections.push(
                        if candidate || external {
                            candidate_balance.diagnostics().2
                        } else {
                            engine.balance_diagnostics().2
                        }
                    );
                }
            }

            rendered.extend_from_slice(&output);
            estimated_speech.extend_from_slice(
                &engine.speech
            );
        }

        let rendered = &rendered[delay..delay + n];
        let estimated =
            &estimated_speech[delay..delay + n];

        let positive = corrections.iter()
            .filter(|&&x| x > 0.5).count();

        let negative = corrections.iter()
            .filter(|&&x| x < -0.5).count();

        let average = corrections.iter()
            .sum::<f32>() / corrections.len() as f32;

        println!("===== CORRECTION DIAGNOSTICS =====");
        println!("Mean speech correction: {average:+.2} dB");
        println!("Boosted frames: {positive}/{}", corrections.len());
        println!("Attenuated frames: {negative}/{}", corrections.len());

        if case == "music-only" || case == "speech-only" {
            let reference = if case == "music-only" {
                &music
            } else {
                &speech
            };

            let mut input_power = 0.0_f64;
            let mut output_power = 0.0_f64;
            let mut error_power = 0.0_f64;
            let mut cross_power = 0.0_f64;
            let mut estimate_cross = 0.0_f64;

            for i in 0..n {
                for ch in 0..2 {
                    let x = reference[i][ch] as f64;
                    let y = rendered[i][ch] as f64;

                    assert!(y.is_finite());

                    input_power += x * x;
                    output_power += y * y;
                    error_power += (y - x).powi(2);
                    cross_power += x * y;
                    estimate_cross +=
                        x * estimated[i][ch] as f64;
                }
            }

            println!("===== SINGLE SOURCE TEST =====");
            println!("Case: {case}");
            println!("Output level change: {:+.2} dB",
                db(output_power / input_power));
            println!("Waveform error relative to input: {:.2} dB",
                db(error_power / input_power));
            let gain = cross_power / input_power;

            let residual = (
                output_power
                - cross_power * cross_power / input_power
            ).max(0.0);

            println!("Reference gain: {:+.2} dB",
                db(gain * gain));

            println!("Gain-compensated waveform error: {:.2} dB",
                db(residual / input_power));

            println!("Reference in speech estimate: {:+.2} dB",
                db((estimate_cross / input_power).powi(2)));

            println!("==============================");
            return;
        }

        let mut totals = [0.0_f64; 6];
        let mut estimator = [0.0_f64; 6];
        let mut improved = 0usize;
        let mut skipped = 0usize;

        for &index in &active {
            let a = index * WINDOW;
            let b = a + WINDOW;

            let Some(result) = fit(
                &speech[a..b],
                &music[a..b],
                &rendered[a..b],
            ) else {
                skipped += 1;
                continue;
            };

            let estimate = fit(
                &speech[a..b],
                &music[a..b],
                &estimated[a..b],
            ).unwrap();

            let before = db(result[0] / result[1]);
            let after = db(result[2] / result[3]);

            if after.abs() < before.abs() {
                improved += 1;
            }

            for i in 0..6 {
                totals[i] += result[i];
                estimator[i] += estimate[i];
            }
        }

        assert!(active.len() > skipped);
        assert!(totals[0] > 0.0 && totals[1] > 0.0);

        println!("Excluded degenerate windows: {skipped}");

        let before = db(totals[0] / totals[1]);
        let after = db(totals[2] / totals[3]);

        println!("\n===== KNOWN SOURCE TEST =====");
        println!("Audio duration: {:.2} seconds",
            n as f64 / 48000.0);
        println!("Active speech windows: {}", active.len());
        println!("Model delay: {delay} samples");
        println!("Input speech/music ratio: {before:+.2} dB");
        println!("Output speech/music ratio: {after:+.2} dB");
        println!("Reference speech gain: {:+.2} dB",
            db(totals[2] / totals[0]));

        println!("Reference music gain: {:+.2} dB",
            db(totals[3] / totals[1]));

        println!("Relative speech improvement: {:+.2} dB",
            after - before);
        println!("Windows closer to equal balance: {improved}/{}",
            active.len() - skipped);
        println!("Estimated speech retention: {:+.2} dB",
            db(estimator[2] / estimator[0]));
        println!("Estimated music leakage: {:+.2} dB",
            db(estimator[3] / estimator[1]));
        println!("Output unexplained residual: {:.2} dB",
            db(totals[4] / totals[5]));
        println!("=============================\n");

        assert!(totals.iter().all(|x| x.is_finite()));
    }
}
