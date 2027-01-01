//! Lossless Rice-coded fixed-predictor codec for mono 16-bit little-endian PCM clips.
//!
//! Shared by `build.rs` (encoder) and `src/sound/pcm.rs` (lazy decoder).
//! Format: `u32` LE sample count, followed by 128-sample blocks with cross-block predictor state:
//! - 3-bit mode `0..=4`: fixed predictor order, 4-bit Rice parameter `k` (`0..=14`), then
//!   zigzag-mapped residuals encoded as unary quotient (`q` zero bits + `1`) + `k`-bit remainder.
//! - 3-bit mode `7`: verbatim raw 16-bit LE samples.

pub const BLOCK_SAMPLES: usize = 128;
const MODE_VERBATIM: u8 = 7;

fn predict(order: u8, prev: [i32; 4]) -> i32 {
    match order {
        0 => 0,
        1 => prev[0],
        2 => 2 * prev[0] - prev[1],
        3 => 3 * prev[0] - 3 * prev[1] + prev[2],
        _ => 4 * prev[0] - 6 * prev[1] + 4 * prev[2] - prev[3],
    }
}

fn push(prev: &mut [i32; 4], sample: i32) {
    *prev = [sample, prev[0], prev[1], prev[2]];
}

fn zigzag_encode(value: i32) -> u32 {
    ((value as u32) << 1) ^ ((value >> 31) as u32)
}

fn zigzag_decode(value: u32) -> i32 {
    ((value >> 1) as i32) ^ -((value & 1) as i32)
}

struct BitWriter {
    bytes: Vec<u8>,
    acc: u64,
    bits: u32,
}

impl BitWriter {
    fn with_capacity(capacity: usize) -> Self {
        Self { bytes: Vec::with_capacity(capacity), acc: 0, bits: 0 }
    }

    fn flush_full_bytes(&mut self) {
        while self.bits >= 8 {
            self.bits -= 8;
            self.bytes.push((self.acc >> self.bits) as u8);
            if self.bits == 0 {
                self.acc = 0;
            } else {
                self.acc &= (1u64 << self.bits) - 1;
            }
        }
    }

    fn write_bits(&mut self, value: u32, count: u32) {
        self.acc = (self.acc << count) | u64::from(value);
        self.bits += count;
        self.flush_full_bytes();
    }

    fn write_rice(&mut self, value: u32, k: u8) {
        let mut q = value >> k;
        while q >= 32 {
            self.write_bits(0, 32);
            q -= 32;
        }
        self.write_bits(1, q + 1);
        if k > 0 {
            self.write_bits(value & ((1u32 << k) - 1), u32::from(k));
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.flush_full_bytes();
        if self.bits > 0 {
            self.bytes.push((self.acc << (8 - self.bits)) as u8);
        }
        self.bytes
    }
}

struct BitReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    acc: u64,
    bits: u32,
}

impl<'a> BitReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0, acc: 0, bits: 0 }
    }

    fn refill(&mut self) {
        while self.bits <= 56 && self.pos < self.bytes.len() {
            self.acc = (self.acc << 8) | u64::from(self.bytes[self.pos]);
            self.pos += 1;
            self.bits += 8;
        }
    }

    fn read_bits(&mut self, count: u32) -> Option<u32> {
        if self.bits < count {
            self.refill();
        }
        if self.bits < count {
            return None;
        }
        self.bits -= count;
        let mask = if count == 32 { u64::MAX } else { (1u64 << count) - 1 };
        Some(((self.acc >> self.bits) & mask) as u32)
    }

    fn read_rice(&mut self, k: u8) -> Option<u32> {
        let mut q = 0u32;
        loop {
            if self.bits == 0 {
                self.refill();
                if self.bits == 0 {
                    return None;
                }
            }
            let valid = (self.acc << (64 - self.bits)) as u64;
            let zeros = valid.leading_zeros();
            if zeros < self.bits {
                q = q.checked_add(zeros)?;
                self.bits -= zeros + 1;
                break;
            }
            q = q.checked_add(self.bits)?;
            self.bits = 0;
        }
        let rem = if k > 0 { self.read_bits(u32::from(k))? } else { 0 };
        Some((q << k) | rem)
    }
}

pub fn encode(pcm: &[u8]) -> Vec<u8> {
    assert_eq!(pcm.len() % 2, 0, "PCM length must be even");
    let count = pcm.len() / 2;
    let count_u32 = u32::try_from(count).expect("PCM clip fits in u32 samples");
    let mut writer = BitWriter::with_capacity(4 + pcm.len() / 2);
    writer.bytes.extend_from_slice(&count_u32.to_le_bytes());

    let mut samples = Vec::with_capacity(count);
    for pair in pcm.chunks_exact(2) {
        samples.push(i32::from(i16::from_le_bytes([pair[0], pair[1]])));
    }

    let mut prev = [0i32; 4];
    let mut residuals = [[0u32; BLOCK_SAMPLES]; 5];
    for chunk in samples.chunks(BLOCK_SAMPLES) {
        let len = chunk.len();
        let mut sums = [0u64; 5];
        let mut block_prev = prev;
        for (i, &sample) in chunk.iter().enumerate() {
            for order in 0..5u8 {
                let u = zigzag_encode(sample - predict(order, block_prev));
                residuals[usize::from(order)][i] = u;
                sums[usize::from(order)] += u64::from(u);
            }
            push(&mut block_prev, sample);
        }

        let verbatim_bits = 3 + len as u64 * 16;
        let mut best: Option<(u8, u8, u64)> = None;
        for order in 0..5u8 {
            let mean = (sums[usize::from(order)] / len as u64).max(1);
            let k_est = mean.ilog2().min(14) as u8;
            let k_lo = k_est.saturating_sub(1);
            let k_hi = (k_est + 1).min(14);
            for k in k_lo..=k_hi {
                let mut bits = 3 + 4;
                for &u in &residuals[usize::from(order)][..len] {
                    bits += u64::from((u >> k) + 1 + u32::from(k));
                    if bits >= verbatim_bits {
                        break;
                    }
                }
                if bits < verbatim_bits && best.is_none_or(|(_, _, b)| bits < b) {
                    best = Some((order, k, bits));
                }
            }
        }

        if let Some((order, k, _)) = best {
            writer.write_bits(u32::from(order), 3);
            writer.write_bits(u32::from(k), 4);
            for &u in &residuals[usize::from(order)][..len] {
                writer.write_rice(u, k);
            }
        } else {
            writer.write_bits(u32::from(MODE_VERBATIM), 3);
            for &sample in chunk {
                writer.write_bits((sample as i16) as u16 as u32, 16);
            }
        }
        prev = block_prev;
    }

    writer.finish()
}

pub fn decode(encoded: &[u8]) -> Box<[u8]> {
    let Some(header) = encoded.get(..4) else {
        return Box::new([]);
    };
    let total = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let mut out = Vec::with_capacity(total * 2);
    let mut reader = BitReader::new(&encoded[4..]);
    let mut prev = [0i32; 4];
    let mut remaining = total;
    while remaining > 0 {
        let len = remaining.min(BLOCK_SAMPLES);
        let Some(mode) = reader.read_bits(3) else {
            break;
        };
        if mode == u32::from(MODE_VERBATIM) {
            for _ in 0..len {
                let Some(bits) = reader.read_bits(16) else {
                    return out.into_boxed_slice();
                };
                let sample = bits as u16 as i16;
                out.extend_from_slice(&sample.to_le_bytes());
                push(&mut prev, i32::from(sample));
            }
        } else if mode <= 4 {
            let Some(k) = reader.read_bits(4) else {
                break;
            };
            let order = mode as u8;
            let k = k as u8;
            for _ in 0..len {
                let Some(u) = reader.read_rice(k) else {
                    return out.into_boxed_slice();
                };
                let sample = predict(order, prev) + zigzag_decode(u);
                let sample_i16 = sample as i16;
                out.extend_from_slice(&sample_i16.to_le_bytes());
                push(&mut prev, sample);
            }
        } else {
            break;
        }
        remaining -= len;
    }
    out.into_boxed_slice()
}
