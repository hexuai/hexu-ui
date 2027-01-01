//! The loudspeaker and microphone of macOS and Windows, as streams of 16-bit little-endian PCM.
//!
//! Both follow the system's default device and convert to its sample rate. Linux uses the programs of
//! its sound server instead.

use std::io;
use std::time::Duration;

#[cfg(target_os = "macos")]
#[path = "sound_device/macos.rs"]
mod system;
#[cfg(windows)]
#[path = "sound_device/windows.rs"]
mod system;

pub use system::{Microphone, Speaker};

/// 48 kHz stereo, and 10 ms of it.
const SPEAKER: Format = Format { rate: 48_000, channels: 2, block: 1920, blocks: 24 };
/// 16 kHz mono, and 20 ms of it.
const MICROPHONE: Format = Format { rate: 16_000, channels: 1, block: 640, blocks: 16 };
/// Silent blocks that go first when the loudspeaker has run dry, so that a writer without a lead
/// does not crackle.
const CUSHION: usize = 4;
/// A device that takes or gives nothing for this long is gone. Some, such as Bluetooth headsets, need
/// more than a second to start.
const GONE: Duration = Duration::from_secs(3);

struct Format {
    rate: u32,
    channels: u16,
    /// Bytes in a block.
    block: usize,
    blocks: usize,
}

fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "the sound device stopped")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use crate::time::Instant;

    /// Plays silence, so a machine with loudspeakers stays quiet.
    #[test]
    fn the_speaker_takes_sound_at_its_own_pace_and_starts_again_after_a_pause() {
        let mut speaker = match Speaker::open() {
            Ok(speaker) => speaker,
            Err(err) => {
                eprintln!("NOT RUN: no loudspeaker here: {err}");
                return;
            }
        };
        let block = [0u8; SPEAKER.block];
        for blocks in [60, 30] {
            let began = Instant::now();
            for _ in 0..blocks {
                speaker.write_all(&block).unwrap();
            }
            speaker.flush().unwrap();
            let took = began.elapsed();
            let lasts = Duration::from_millis(10 * (blocks + CUSHION as u64));
            assert!(took > lasts.mul_f32(0.7), "{took:?} for {lasts:?}");
            assert!(took < lasts + GONE, "{took:?} for {lasts:?}");
        }
    }

    #[test]
    #[ignore = "opens the microphone, for which macOS asks the user"]
    fn the_microphone_gives_sound_at_its_own_pace() {
        let mut microphone = Microphone::open().unwrap();
        let mut second = vec![0u8; 32_000];
        let began = Instant::now();
        microphone.read_exact(&mut second).unwrap();
        let took = began.elapsed();
        assert!((0.5..3.0).contains(&took.as_secs_f32()), "{took:?}");
        let samples = second.as_chunks::<2>().0.iter().map(|&pair| i16::from_le_bytes(pair));
        eprintln!("loudest sample: {}", samples.map(i16::unsigned_abs).max().unwrap_or(0));
    }
}
