//! SID-inspired patches. Pitch tables advance at 50 Hz independently of the audio block size.

use super::{DT, RATE, sine};

const TICK: usize = RATE / 50;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Patch {
    Lead,
    Arp([f32; 3]),
    Bass { kick: bool, low: f32, band: f32 },
    Noise { snare: bool, bits: u32 },
}

// Smooth each oscillator edge over two samples to suppress aliasing (polyBLEP).
fn edge(phase: f32, width: f32) -> f32 {
    if phase < width {
        -(1.0 - phase / width).powi(2)
    } else if phase > 1.0 - width {
        (1.0 + (phase - 1.0) / width).powi(2)
    } else {
        0.0
    }
}

fn pulse(phase: f32, duty: f32, step: f32) -> f32 {
    let raw = if phase < duty { 1.0 } else { -1.0 };
    raw + 1.0 - 2.0 * duty + edge(phase, step) - edge((phase + 1.0 - duty).fract(), step)
}

impl Patch {
    pub(super) fn envelope(self) -> (f32, f32, f32) {
        match self {
            Self::Lead => (0.17, 0.028, 0.095),
            Self::Arp(_) => (0.31, 0.06, 0.04),
            Self::Bass { .. } => (0.32, 0.074, 0.02),
            Self::Noise { snare: true, .. } => (0.052, 0.014, 0.045),
            Self::Noise { snare: false, .. } => (0.018, 0.009, 0.015),
        }
    }

    /// Return the pitch multiplier and sample without resetting phase on a table change.
    pub(super) fn next(&mut self, age: usize, phase: f32, hz: f32, fast: f32) -> (f32, f32) {
        let tick = age / TICK;
        let t = age as f32 * DT;
        match self {
            Self::Lead => {
                let bend = 1.0 + 0.065 * fast + 0.009 * sine(6.0 * t) * (t * 9.0).min(1.0);
                let duty = 0.31 - 0.19 * sine(3.2 * t + 0.24);
                (bend, pulse(phase, duty, hz * DT * bend))
            }
            Self::Arp(table) => {
                let bend = table[tick % table.len()];
                let duty = 0.32 + 0.16 * sine(1.9 * t);
                (bend, pulse(phase, duty, hz * DT * bend))
            }
            Self::Bass { kick, low, band } => {
                // Borrow the bass voice for a two-tick kick, then open the resonant low-pass.
                if *kick && tick < 2 {
                    return ((55.0 + 150.0 * (-120.0 * t).exp()) / hz, 1.0 - 4.0 * (phase - 0.5).abs());
                }
                let saw = 2.0 * phase - 1.0 - edge(phase, hz * DT);
                let cutoff = 0.028 + 0.21 * fast;
                *low += cutoff * *band;
                *band += cutoff * (saw - *low - 0.68 * *band);
                (1.0, *low)
            }
            Self::Noise { snare, bits } => {
                let stride = if *snare { 5 } else { 2 };
                if age.is_multiple_of(stride) {
                    let tap = ((*bits >> 22) ^ (*bits >> 17)) & 1;
                    *bits = ((*bits << 1) | tap) & 0x7fffff;
                }
                let noise = (*bits >> 15) as f32 / 128.0 - 1.0;
                let snap = if *snare { fast * (4.0 * (phase - 0.5).abs() - 1.0) } else { 0.0 };
                (1.0 + 0.7 * fast, noise + snap)
            }
        }
    }
}
