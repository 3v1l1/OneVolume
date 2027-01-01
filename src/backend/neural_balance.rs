/// Experimental automatic balance of estimated audio sources.
pub struct NeuralBalance {
    speech_power: f32,
    background_power: f32,
    correction_db: f32,
    #[cfg(test)]
    test_correction_limit: f32,
    background_history: [f32; 150],
    background_position: usize,
}

impl NeuralBalance {
    const MAX_CORRECTION_DB: f32 = 6.0;
    const SILENCE_DB: f32 = -60.0;
    const DEAD_BAND_DB: f32 = 1.5;

    pub fn new() -> Self {
        Self {
            speech_power: 0.0,
            background_power: 0.0,
            correction_db: 0.0,
            #[cfg(test)]
            test_correction_limit: Self::MAX_CORRECTION_DB,
            background_history: [0.0; 150],
            background_position: 0,
        }
    }

    fn has_persistent_background(&self) -> bool {
        // Require background energy to persist across
        // approximately 1.5 seconds of 10 ms frames.
        let minimum_power =
            (self.background_power * 0.1).max(1e-6);

        let persistent = self.background_history.iter()
            .filter(|&&power| power >= minimum_power)
            .count();

        persistent >= 143
    }

    #[cfg(test)]
    pub fn set_test_correction_limit(&mut self, limit: f32) {
        assert!((6.0..=12.0).contains(&limit));
        self.test_correction_limit = limit;
    }

    pub fn diagnostics(&self) -> (f32, f32, f32, bool) {
        let speech_db =
            10.0 * self.speech_power.max(1e-12).log10();

        let background_db =
            10.0 * self.background_power.max(1e-12).log10();

        let eligible = speech_db > Self::SILENCE_DB
            && background_db > Self::SILENCE_DB
            && (background_db - speech_db).abs() < 24.0
            && (background_db >= speech_db
                || self.has_persistent_background());

        (
            speech_db,
            background_db,
            self.correction_db,
            eligible,
        )
    }

    pub fn process_frame(
        &mut self,
        speech: &[[f32; 2]],
        background: &[[f32; 2]],
        output: &mut [[f32; 2]],
    ) {
        let n = speech.len()
            .min(background.len())
            .min(output.len());

        if n == 0 {
            return;
        }

        let dt = n as f32 / 48_000.0;

        let power = |frames: &[[f32; 2]]| {
            frames[..n].iter().flatten()
                .map(|x| x * x).sum::<f32>()
                / (2 * n) as f32
        };

        let alpha = 1.0 - (-dt / 0.150).exp();

        self.speech_power += alpha
            * (power(speech) - self.speech_power);

        let background_frame_power = power(background);

        self.background_power += alpha
            * (background_frame_power - self.background_power);

        self.background_history[self.background_position] =
            background_frame_power;

        self.background_position =
            (self.background_position + 1)
            % self.background_history.len();

        let speech_db =
            10.0 * self.speech_power.max(1e-12).log10();

        let background_db =
            10.0 * self.background_power.max(1e-12).log10();

        let difference = background_db - speech_db;

        #[cfg(test)]
        let limit = self.test_correction_limit;

        #[cfg(not(test))]
        let limit = Self::MAX_CORRECTION_DB;

        let target = if speech_db > Self::SILENCE_DB
            && background_db > Self::SILENCE_DB
            && difference.abs() < 24.0
            && (difference >= 0.0
                || self.has_persistent_background())
        {
            let error = difference.signum()
                * (difference.abs() - Self::DEAD_BAND_DB)
                    .max(0.0);

            (error * 0.5).clamp(
                -limit,
                limit,
            )
        } else {
            0.0
        };

        let previous = self.correction_db;
        let smoothing = 1.0 - (-dt / 0.200).exp();

        self.correction_db +=
            smoothing * (target - self.correction_db);

        for i in 0..n {
            let progress = (i + 1) as f32 / n as f32;

            let correction = previous
                + progress * (self.correction_db - previous);

            let speech_gain = 10f32.powf(correction / 20.0);
            let background_gain = 1.0 / speech_gain;

            for ch in 0..2 {
                output[i][ch] =
                    speech[i][ch] * speech_gain
                    + background[i][ch] * background_gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(s: f32, b: f32) -> f32 {
        let mut balance = NeuralBalance::new();
        let speech = [[s; 2]; 480];
        let background = [[b; 2]; 480];
        let mut output = [[0.0; 2]; 480];

        for _ in 0..300 {
            balance.process_frame(
                &speech, &background, &mut output
            );

            assert!(output.iter().flatten()
                .all(|x| x.is_finite()));
        }

        balance.correction_db
    }

    #[test]
    fn balances_quiet_dialogue() {
        let correction = settle(0.025, 0.1);
        let before = 20.0 * 4.0_f32.log10();
        let after = before - 2.0 * correction;

        println!("Dialogue correction: {correction:.2} dB");
        println!("Difference: {before:.2} -> {after:.2} dB");

        assert!(correction > 5.0);
        assert!(after.abs() < 1.6);
    }

    #[test]
    fn balances_loud_dialogue() {
        let correction = settle(0.1, 0.025);

        println!("Dialogue correction: {correction:.2} dB");

        assert!(correction < -5.0);
        assert!(correction >= -6.0);
    }

    #[test]
    fn preserves_balanced_audio() {
        assert!(settle(0.1, 0.1).abs() < 1e-6);
    }

    #[test]
    fn preserves_music_only() {
        assert!(settle(0.0, 0.1).abs() < 1e-6);
    }

    #[test]
    fn preserves_dialogue_only() {
        assert!(settle(0.1, 0.0).abs() < 1e-6);
    }

    #[test]
    fn preserves_silence() {
        assert!(settle(0.0, 0.0).abs() < 1e-6);
    }

    #[test]
    fn protects_speech_with_intermittent_residual() {
        let mut balance = NeuralBalance::new();
        let mut output = [[0.0; 2]; 480];

        for frame in 0..400 {
            let speaking = frame % 80 < 60;

            let speech = [
                [if speaking { 0.1 } else { 0.0 }; 2];
                480
            ];

            let residual = [
                [if speaking { 0.025 } else { 0.0 }; 2];
                480
            ];

            balance.process_frame(
                &speech, &residual, &mut output
            );

            assert!(balance.correction_db >= -1e-6);
            assert!(output.iter().flatten()
                .all(|x| x.is_finite()));
        }
    }

    #[test]
    fn correction_changes_smoothly() {
        let mut balance = NeuralBalance::new();
        let speech = [[0.025; 2]; 480];
        let background = [[0.1; 2]; 480];
        let mut output = [[0.0; 2]; 480];

        for _ in 0..300 {
            let previous = balance.correction_db;

            balance.process_frame(
                &speech, &background, &mut output
            );

            assert!(
                (balance.correction_db - previous).abs()
                    < 0.3
            );

            assert!(balance.correction_db.abs() <= 6.0);
        }
    }
}
