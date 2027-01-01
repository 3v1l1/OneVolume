/// Experimental CPU-only stereo dialogue enhancement.
///
/// This is spatial enhancement, not speech source separation.
#[derive(Debug, Clone, Copy)]
pub struct DialogueProcessor {
    side_gain: f32,
}

impl DialogueProcessor {
    pub fn new() -> Self {
        Self {
            side_gain: 0.5,
        }
    }

    pub fn process_stereo(&self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let mid = (*l + *r) * 0.5;
            let side = (*l - *r) * 0.5;

            *l = mid + side * self.side_gain;
            *r = mid - side * self.side_gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_centered_audio() {
        let processor = DialogueProcessor::new();
        let mut left = [0.4];
        let mut right = [0.4];

        processor.process_stereo(&mut left, &mut right);

        assert!((left[0] - 0.4).abs() < 1e-6);
        assert!((right[0] - 0.4).abs() < 1e-6);
    }

    #[test]
    fn reduces_side_energy() {
        let processor = DialogueProcessor::new();
        let mut left = [0.4];
        let mut right = [-0.4];

        processor.process_stereo(&mut left, &mut right);

        assert!((left[0] - 0.2).abs() < 1e-6);
        assert!((right[0] + 0.2).abs() < 1e-6);
    }

    #[test]
    fn preserves_silence() {
        let processor = DialogueProcessor::new();
        let mut left = [0.0; 1024];
        let mut right = [0.0; 1024];

        processor.process_stereo(&mut left, &mut right);

        assert!(left.iter().all(|s| *s == 0.0));
        assert!(right.iter().all(|s| *s == 0.0));
    }
}
