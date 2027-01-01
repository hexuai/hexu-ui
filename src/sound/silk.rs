//! Bowed erhu and plucked guzheng samples, with synthesized dizi and pipa.

use super::{RATE, Synth, Tone, Voice, grain, sine};
use crate::band::Key;

#[cfg(not(target_arch = "wasm32"))]
macro_rules! pcm_string {
    ($name:expr) => {
        super::pcm::string($name)
    };
}

#[cfg(target_arch = "wasm32")]
macro_rules! pcm_string {
    ($name:expr) => {
        &[] as &[u8]
    };
}

impl Voice {
    pub(super) fn erhu(&mut self, t: f32, left: f32, from: f32) -> f32 {
        let (pcm, root): (&[u8], _) = if self.hz < 338.0 {
            (pcm_string!("erhu-d4"), 291.0)
        } else if self.hz < 416.0 {
            (pcm_string!("erhu-g4"), 393.0)
        } else if self.hz < 480.0 {
            (pcm_string!("erhu-a4"), 441.5)
        } else {
            (pcm_string!("erhu-c5"), 526.0)
        };
        // Slide from the preceding finger position, then widen the vibrato as the bow settles.
        let u = (t / (0.085 + 0.52 * (from - 1.0).abs())).min(1.0);
        let glide = (from - 1.0) * (1.0 - u * u * (3.0 - 2.0 * u));
        let vibrato = sine(5.3 * t + 0.17 * sine(0.81 * t)) * ((t - 0.09) / 0.33).clamp(0.0, 1.0);
        let bow = (t / 0.055).min(1.0) * (left / 0.20).min(1.0) * (1.0 + 0.07 * vibrato);
        self.sample(pcm, root, 1.0 + glide + 0.017 * vibrato) * bow
    }

    pub(super) fn guzheng(&mut self, t: f32) -> f32 {
        let (pcm, root): (&[u8], _) = if self.hz < 170.0 {
            (pcm_string!("guzheng-c3"), 130.3)
        } else {
            (pcm_string!("guzheng-a3"), 218.9)
        };
        // Left-hand pressure rises after the nail strike.
        let pressure = ((t - 0.12) / 0.22).clamp(0.0, 1.0);
        self.sample(pcm, root, 1.0 + pressure * (0.006 + 0.008 * sine(4.6 * t)))
    }

    pub(super) fn dizi(&self, t: f32, left: f32) -> (f32, f32, f32) {
        let vibrato = sine(5.7 * t + 0.09 * sine(t * 1.1)) * (t / 0.32).min(1.0);
        let breath = (t / 0.055).min(1.0) * (left / 0.115).min(1.0) * (0.94 + 0.06 * vibrato);
        let wind = grain(self.age / 5) * (0.062 + 0.17 * self.fast);
        let p = self.phase + wind * 0.017;
        let bore = sine(p) + 0.29 * sine(p * 2.0) + 0.15 * sine(p * 3.0);
        // The dimo membrane adds a bright buzz on the louder part of the breath.
        let membrane = (0.14 * sine(p * 4.0) + 0.09 * sine(p * 5.0) + 0.06 * sine(p * 7.0)) * breath;
        (1.0, 1.0 + 0.005 * vibrato - 0.021 * self.fast, (bore + wind + membrane) * breath)
    }

    pub(super) fn pipa(&self, t: f32) -> f32 {
        let nail = 0.43 * grain(self.age / 3) + 0.61 * sine(self.hz * 5.04 * t);
        let body = 0.7 * sine(self.phase) + 0.52 * sine(self.second) + 0.41 * sine(3.0 * self.phase);
        (body * self.slow + nail * self.fast) * (t / 0.0015).min(1.0)
    }
}

impl Synth {
    pub(super) fn silk(&mut self, key: &Key, beat: usize, wait: usize) {
        let step = (key.step() * 2.0) as f32;
        let n = beat % 16;
        let phrase = beat / 16 % 4;
        let pitch = |degree| key.degree(degree);
        let after = |seconds: f32| wait + (seconds * RATE as f32).round() as usize;
        let melody = [
            [0, 1, 3, 2, 1, 5, 4, 3, 2, 3, 2],
            [0, 1, 2, 1, 0, 3, 4, 5, 4, 3, 1],
            [0, 3, 4, 3, 2, 5, 6, 5, 3, 1, 2],
            [0, 2, 3, 4, 3, 6, 5, 4, 3, 2, 1],
        ][phrase];
        let bow = match n {
            0 => Some((0, 1.45)),
            1 => Some((1, 3.38)),
            4 => Some((2, 2.38)),
            6 => Some((3, 1.27)),
            7 => Some((4, 2.1)),
            13 => Some((9, 2.35)),
            15 => Some((10, 1.35)),
            _ => None,
        };
        if let Some((i, length)) = bow {
            let hz = pitch(melody[i]);
            let from = match i {
                0 => 1.08,
                1 | 9 => pitch(melody[i] - 1) / hz,
                _ => pitch(melody[i - 1]) / hz,
            };
            self.add(Voice::new(Tone::Erhu { from }, hz, 0.36, -0.13, wait, length * step));
        }

        // The flute answers in the upper register, with a quick grace note on the first breath.
        if let 8..=11 = n {
            let degree = melody[n - 3];
            if n == 8 {
                self.add(Voice::new(Tone::Dizi, pitch(degree + 1), 0.087, 0.33, wait, 0.10));
            }
            let offset = if n == 8 { 0.064 } else { 0.0 };
            let duration = if n == 11 { 2.25 } else { 1.18 };
            self.add(Voice::new(Tone::Dizi, pitch(degree), 0.108, 0.33, after(offset), step * duration - offset));
        }

        if n.is_multiple_of(2) {
            let bass = [-5, -2, -4, -2, -5, -3, -2, -4][n / 2];
            self.add(Voice::new(Tone::Guzheng, pitch(bass), 0.345, -0.40, wait, 2.5));
        }
        if matches!(n, 1 | 12) {
            for (i, degree) in [-5, -2, 0, 1, 2].into_iter().enumerate() {
                self.add(Voice::new(Tone::Guzheng, pitch(degree), 0.18, -0.29, after(i as f32 * 0.051), 2.0));
            }
        }
        if matches!(n, 3 | 10 | 14) {
            let degree = match n {
                3 => melody[1],
                10 => melody[7] - 5,
                _ => melody[9],
            };
            for (i, gain) in [0.093, 0.064, 0.071, 0.057, 0.078].into_iter().enumerate() {
                self.add(Voice::new(Tone::Pipa, pitch(degree), gain, 0.43, after(i as f32 * 0.066), 0.46));
            }
        }
    }
}
