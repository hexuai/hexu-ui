"""Pack the office ambience and one-shots. Run with the directory of WAV masters.

uv run scripts/gen_office_audio.py path/to/masters
The application builds from the committed mono 24 kHz signed little-endian PCM.
"""

# /// script
# requires-python = ">=3.12"
# dependencies = ["numpy==2.6.0"]
# ///

from pathlib import Path
import argparse
import wave

import numpy as np

OUT = Path(__file__).resolve().parents[1] / "assets/office/audio"
RATE = 24_000
# Master, in/out seconds, peak dBFS. Leave headroom for simultaneous events.
CUTS = {
    "room": ("room", 0, 10, -38),
    "keys-a": ("keys", 0.22, 0.69, -18),
    "keys-b": ("keys", 1.43, 1.89, -18),
    "keys-c": ("keys", 2.95, 3.69, -18),
    "coffee": ("coffee", 0.68, 1.86, -21),
    "delegate": ("delegate", 0, 0.54, -21),
    "tool": ("tool", 0, 0.35, -24),
    "build": ("build", 0, 0.84, -24),
    "click": ("click", 0, 0.12, -14),
    "attention": ("bell", 0.236, 1.56, -17),
    "done": ("resolved", 0, 2.48, -21),
}


def downmix(path: Path) -> np.ndarray:
    with wave.open(str(path), "rb") as src:
        assert (src.getframerate(), src.getnchannels(), src.getsampwidth()) == (48000, 2, 2)
        frames = np.frombuffer(src.readframes(src.getnframes()), dtype="<i2")
    # Windowed sinc low-pass before decimation, centered to preserve the attack.
    taps = np.sinc(0.45 * np.arange(-32, 33)) * np.hanning(65)
    mono = frames.reshape(-1, 2).mean(axis=1)
    return np.convolve(mono, taps / taps.sum(), mode="same")[::2]


def generate(masters: Path) -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    for name, (source, start, end, peak) in CUTS.items():
        samples = downmix(masters / f"{source}.wav")[round(start * RATE):round(end * RATE)]
        samples -= samples.mean()
        if name == "room":
            # Equal-power overlap across the seam. The mixer interpolates the last pair.
            n = RATE // 2
            angle = np.linspace(0, np.pi / 2, n)
            blend = samples[-n:] * np.cos(angle) + samples[:n] * np.sin(angle)
            samples = np.concatenate([blend, samples[n:-n], blend[:1]])
        else:
            n = min(len(samples) // 4, RATE // (4 if name == "done" else 25))
            samples[:24] *= np.linspace(0, 1, 24)
            samples[-n:] *= np.linspace(1, 0, n)
        samples *= (32767 * 10 ** (peak / 20)) / np.max(np.abs(samples))
        (OUT / f"{name}.pcm").write_bytes(samples.round().astype("<i2").tobytes())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("masters", type=Path)
    generate(parser.parse_args().masters)
