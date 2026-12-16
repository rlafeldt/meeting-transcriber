use std::f64::consts::PI;

const ZERO_CROSSINGS: f64 = 16.0;

pub struct Resampler {
    step: f64,
    cutoff: f64,
    half_width: usize,
    history: Vec<f32>,
    position: f64,
}

impl Resampler {
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        let step = from_rate as f64 / to_rate as f64;
        let cutoff = (1.0 / step).min(1.0) * 0.94;
        let half_width = (ZERO_CROSSINGS / cutoff).ceil() as usize;
        Self {
            step,
            cutoff,
            half_width,
            history: vec![0.0; half_width],
            position: half_width as f64,
        }
    }

    pub fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        self.history.extend_from_slice(input);
        let half = self.half_width;
        while (self.position as usize) + half < self.history.len() {
            let center = self.position.floor() as usize;
            let mut acc = 0.0f64;
            for i in (center + 1 - half)..=(center + half) {
                let x = i as f64 - self.position;
                acc += self.history[i] as f64 * self.kernel(x);
            }
            output.push(acc as f32);
            self.position += self.step;
        }
        let consumed = (self.position.floor() as usize).saturating_sub(half);
        if consumed > 0 {
            self.history.drain(..consumed);
            self.position -= consumed as f64;
        }
    }

    fn kernel(&self, x: f64) -> f64 {
        let reach = self.half_width as f64;
        if x.abs() >= reach {
            return 0.0;
        }
        let window = 0.5 * (1.0 + (PI * x / reach).cos());
        let t = x * self.cutoff;
        let sinc = if t.abs() < 1e-9 { 1.0 } else { (PI * t).sin() / (PI * t) };
        self.cutoff * sinc * window
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hz: f64, seconds: f64) -> Vec<f32> {
        (0..(rate as f64 * seconds) as usize)
            .map(|n| (2.0 * PI * hz * n as f64 / rate as f64).sin() as f32)
            .collect()
    }

    fn rms(samples: &[f32]) -> f64 {
        (samples.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
    }

    fn resample_in_chunks(from: u32, to: u32, input: &[f32], chunk: usize) -> Vec<f32> {
        let mut resampler = Resampler::new(from, to);
        let mut out = Vec::new();
        for part in input.chunks(chunk) {
            resampler.process(part, &mut out);
        }
        out
    }

    #[test]
    fn output_length_follows_the_rate_ratio() {
        for from in [48_000, 44_100, 24_000, 16_000] {
            let out = resample_in_chunks(from, 16_000, &tone(from, 440.0, 2.0), 512);
            assert!((out.len() as i64 - 32_000).abs() < 80, "{from}: {}", out.len());
        }
    }

    #[test]
    fn speech_band_tone_keeps_its_level() {
        let out = resample_in_chunks(48_000, 16_000, &tone(48_000, 1_000.0, 1.0), 480);
        let level = rms(&out[2_000..14_000]);
        assert!((level - std::f64::consts::FRAC_1_SQRT_2).abs() < 0.02, "{level}");
    }

    #[test]
    fn tone_above_the_new_nyquist_is_removed() {
        let out = resample_in_chunks(48_000, 16_000, &tone(48_000, 12_000.0, 1.0), 480);
        let level = rms(&out[2_000..14_000]);
        assert!(level < 0.01, "{level}");
    }

    #[test]
    fn chunk_size_does_not_change_the_result() {
        let input = tone(44_100, 700.0, 0.5);
        let a = resample_in_chunks(44_100, 16_000, &input, 64);
        let b = resample_in_chunks(44_100, 16_000, &input, 4_096);
        assert_eq!(a.len(), b.len());
        assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-5));
    }
}
