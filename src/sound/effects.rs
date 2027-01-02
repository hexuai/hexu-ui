//! Short samples mixed on a single output stream, independent of the band.

#[cfg(not(target_arch = "wasm32"))]
use super::{BLOCK, Player, RATE, play, samples, write_block};
#[cfg(target_arch = "wasm32")]
use super::Player;
use crossbeam_channel::Sender;
#[cfg(not(target_arch = "wasm32"))]
use crossbeam_channel::Receiver;
#[cfg(not(target_arch = "wasm32"))]
use std::io::Write;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use crate::time::{Duration, Instant};

pub struct Sample {
    pub pcm: &'static [u8],
    looping: bool,
    cursor: f64,
    pitch: f32,
    gains: [f32; 2],
}

impl Sample {
    pub fn new(pcm: &'static [u8], pan: f32, gain: f32, pitch: f32) -> Self {
        let pan = pan.clamp(-1.0, 1.0);
        let gains = [1.0 - pan, 1.0 + pan].map(|level| gain * (0.5 * level).sqrt());
        Self { pcm, looping: false, cursor: 0.0, pitch, gains }
    }

    pub fn looping(mut self) -> Self {
        self.looping = true;
        self
    }
}

pub struct Effects {
    player: Player,
    sender: Sender<Sample>,
}

impl Effects {
    #[cfg(target_arch = "wasm32")]
    pub fn start() -> Self {
        let (sender, _receiver) = crossbeam_channel::bounded(16);
        Self {
            player: Player::noop(),
            sender,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn start() -> Self {
        let (sender, receiver) = crossbeam_channel::bounded(16);
        let player = Player::spawn("hexu-ui-arena", move |stop| play(stop, |pipe| stream(&receiver, stop, pipe)));
        Self { player, sender }
    }

    pub fn play(&self, sample: Sample) {
        let _ = self.sender.try_send(sample);
    }

    pub fn has_failed(&self) -> bool {
        self.player.has_failed()
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn mix(active: &mut Vec<Sample>, frames: &mut [[f32; 2]; BLOCK]) {
    frames.fill([0.0; 2]);
    active.retain_mut(|sample| {
        for frame in frames.iter_mut() {
            let value = samples::read(sample.pcm, &mut sample.cursor, sample.pitch).or_else(|| {
                if !sample.looping {
                    return None;
                }
                sample.cursor -= (sample.pcm.len() / 2).saturating_sub(1) as f64;
                samples::read(sample.pcm, &mut sample.cursor, sample.pitch)
            });
            let Some(value) = value else { return false };
            frame[0] += value * sample.gains[0];
            frame[1] += value * sample.gains[1];
        }
        true
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn stream(receiver: &Receiver<Sample>, stop: &AtomicBool, pipe: &mut dyn Write) -> std::io::Result<()> {
    let mut active = Vec::new();
    let mut frames = [[0.0; 2]; BLOCK];
    let mut next = Instant::now();
    let period = Duration::from_secs_f64(BLOCK as f64 / RATE as f64);
    loop {
        // Keep hits close to the picture even when the system player buffers ahead.
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        let ending = stop.load(Ordering::Relaxed);
        if !ending {
            active.extend(receiver.try_iter());
        }
        mix(&mut active, &mut frames);
        if ending {
            for (i, frame) in frames.iter_mut().enumerate() {
                let fade = 1.0 - (i + 1) as f32 / BLOCK as f32;
                *frame = frame.map(|sample| sample * fade);
            }
        }
        write_block(pipe, &frames)?;
        if ending {
            return pipe.flush();
        }
        next = (next + period).max(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambience_wraps_while_one_shots_end() {
        let pcm = &[0, 64, 0, 32, 0, 64];
        let mut active = vec![Sample::new(pcm, -1.0, 1.0, 1.0).looping(), Sample::new(pcm, 1.0, 1.0, 1.0)];
        let mut frames = [[0.0; 2]; BLOCK];
        mix(&mut active, &mut frames);
        mix(&mut active, &mut frames);
        assert_eq!(frames[0], [0.5, 0.0]);
        assert_eq!(frames[4], [0.5, 0.0]);
        assert_eq!(active.len(), 1);
    }

    #[test]
    fn overlapping_samples_pan_and_end_in_silence() {
        let pcm = &[0, 64, 0, 32, 0, 0];
        let mut active = vec![Sample::new(pcm, -1.0, 1.0, 1.0), Sample::new(pcm, 1.0, 0.5, 2.0)];
        let mut frames = [[0.0; 2]; BLOCK];
        mix(&mut active, &mut frames);
        assert_eq!(frames[0], [0.5, 0.25]);
        assert_eq!(frames[1], [0.375, 0.125]);
        assert_eq!(frames[2], [0.25, 0.0]);
        assert!(active.is_empty());
        mix(&mut active, &mut frames);
        assert_eq!(frames, [[0.0; 2]; BLOCK]);
    }
}
