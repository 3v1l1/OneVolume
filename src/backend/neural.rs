use anyhow::{ensure, Result};
use deep_filter_rt::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::Array2;

/// Experimental stereo speech estimator.
/// Must run outside the PipeWire real-time callback.
pub struct NeuralProcessor {
    model: DfTract,
    input: Array2<f32>,
    speech: Array2<f32>,
    delay_line: Vec<[f32; 2]>,
    delay_pos: usize,
}

impl NeuralProcessor {
    pub const SAMPLE_RATE: usize = 48_000;
    pub const FRAME_SIZE: usize = 480;

    pub fn new() -> Result<Self> {
        let params = RuntimeParams::default_with_ch(2);
        let model = DfTract::new(DfParams::default(), &params)?;

        ensure!(model.ch == 2);
        ensure!(model.hop_size == Self::FRAME_SIZE);
        ensure!(model.delay() > 0);

        let delay = model.delay();

        Ok(Self {
            model,
            input: Array2::zeros((2, Self::FRAME_SIZE)),
            speech: Array2::zeros((2, Self::FRAME_SIZE)),
            delay_line: vec![[0.0; 2]; delay],
            delay_pos: 0,
        })
    }

    pub fn delay_samples(&self) -> usize {
        self.delay_line.len()
    }

    /// Returns the model's local SNR estimate.
    /// Speech and residual together reconstruct delayed input.
    pub fn process_frame(
        &mut self,
        input: &[[f32; 2]],
        speech: &mut [[f32; 2]],
        background: &mut [[f32; 2]],
    ) -> Result<f32> {
        ensure!(input.len() == Self::FRAME_SIZE);
        ensure!(speech.len() == Self::FRAME_SIZE);
        ensure!(background.len() == Self::FRAME_SIZE);
        ensure!(input.iter().flatten().all(|x| x.is_finite()));

        for (i, frame) in input.iter().enumerate() {
            self.input[[0, i]] = frame[0];
            self.input[[1, i]] = frame[1];
        }

        let snr = self.model.process(
            self.input.view(),
            self.speech.view_mut(),
        )?;

        ensure!(self.speech.iter().all(|x| x.is_finite()));

        for i in 0..Self::FRAME_SIZE {
            let delayed = self.delay_line[self.delay_pos];

            self.delay_line[self.delay_pos] = input[i];
            self.delay_pos =
                (self.delay_pos + 1) % self.delay_line.len();

            for ch in 0..2 {
                speech[i][ch] = self.speech[[ch, i]];
                background[i][ch] =
                    delayed[ch] - speech[i][ch];
            }
        }

        Ok(snr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neural_delay_is_correct() {
        let processor = NeuralProcessor::new().unwrap();

        assert_eq!(processor.delay_samples(), 1440);

        let delay_ms = processor.delay_samples() as f32
            / NeuralProcessor::SAMPLE_RATE as f32 * 1000.0;

        println!("Neural delay: {delay_ms:.2} ms");
    }

    #[test]
    fn neural_preserves_silence() {
        let mut processor = NeuralProcessor::new().unwrap();
        let input = [[0.0; 2]; 480];
        let mut speech = [[0.0; 2]; 480];
        let mut background = [[0.0; 2]; 480];

        for _ in 0..100 {
            processor.process_frame(
                &input, &mut speech, &mut background
            ).unwrap();

            assert!(speech.iter().flatten()
                .all(|x| x.abs() < 1e-6));

            assert!(background.iter().flatten()
                .all(|x| x.abs() < 1e-6));
        }
    }

    #[test]
    fn neural_reconstructs_stereo_input() {
        let mut processor = NeuralProcessor::new().unwrap();
        let delay = processor.delay_samples();

        let original: Vec<[f32; 2]> = (0..480 * 200)
            .map(|i| {
                let t = i as f32 / 48000.0;
                [
                    0.15 * (t * 754.0).sin(),
                    0.08 * (t * 4398.0).sin(),
                ]
            })
            .collect();

        let mut speech = [[0.0; 2]; 480];
        let mut background = [[0.0; 2]; 480];
        let mut max_error = 0.0_f32;

        for (frame, input) in original.chunks_exact(480).enumerate() {
            processor.process_frame(
                input, &mut speech, &mut background
            ).unwrap();

            for i in 0..480 {
                let pos = frame * 480 + i;
                let expected = if pos >= delay {
                    original[pos - delay]
                } else {
                    [0.0; 2]
                };

                for ch in 0..2 {
                    let reconstructed =
                        speech[i][ch] + background[i][ch];

                    assert!(reconstructed.is_finite());

                    max_error = max_error.max(
                        (reconstructed - expected[ch]).abs()
                    );
                }
            }
        }

        println!("Maximum reconstruction error: {max_error:.9}");
        assert!(max_error < 1e-6);
    }
}
