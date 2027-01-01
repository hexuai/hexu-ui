//! ISO/IEC 18004 Model 2, one byte segment. Prefer M, falling back to L for long links.

// Total codewords, then (block count, parity codewords per block) for M and L.
const VERSIONS: [(usize, (usize, usize), (usize, usize)); 20] = [
    (26, (1, 10), (1, 7)),
    (44, (1, 16), (1, 10)),
    (70, (1, 26), (1, 15)),
    (100, (2, 18), (1, 20)),
    (134, (2, 24), (1, 26)),
    (172, (4, 16), (2, 18)),
    (196, (4, 18), (2, 20)),
    (242, (4, 22), (2, 24)),
    (292, (5, 22), (2, 30)),
    (346, (5, 26), (4, 18)),
    (404, (5, 30), (4, 20)),
    (466, (8, 22), (4, 24)),
    (532, (9, 22), (4, 26)),
    (581, (9, 24), (4, 30)),
    (655, (10, 24), (6, 22)),
    (733, (10, 28), (6, 24)),
    (815, (11, 28), (6, 28)),
    (901, (13, 26), (6, 30)),
    (991, (14, 26), (7, 28)),
    (1085, (16, 26), (8, 28)),
];

#[derive(Clone)]
pub struct Qr {
    pub size: usize,
    modules: Vec<bool>,
}

impl Qr {
    pub fn dark(&self, x: usize, y: usize) -> bool {
        self.modules[y * self.size + x]
    }

    pub fn encode(bytes: &[u8]) -> Option<Self> {
        for low in [false, true] {
            for (i, &(total, medium, light)) in VERSIONS.iter().enumerate() {
                let (blocks, ecc) = if low { light } else { medium };
                let capacity = total - blocks * ecc;
                let wide = i + 1 >= 10;
                if bytes.len() <= capacity - if wide { 3 } else { 2 } {
                    let data = codewords(bytes, wide, capacity, blocks, ecc);
                    let symbol = Symbol::new(i + 1, &data);
                    return (0..8)
                        .map(|mask| symbol.masked(low, mask))
                        .min_by_key(Self::penalty);
                }
            }
        }
        None
    }

    fn penalty(&self) -> usize {
        let n = self.size;
        let mut score = 0;
        for i in 0..n {
            score += line_penalty((0..n).map(|j| self.dark(i, j)));
            score += line_penalty((0..n).map(|j| self.dark(j, i)));
        }
        for y in 1..n {
            for x in 1..n {
                let color = self.dark(x, y);
                if self.dark(x - 1, y) == color
                    && self.dark(x, y - 1) == color
                    && self.dark(x - 1, y - 1) == color
                {
                    score += 3;
                }
            }
        }
        let dark = self.modules.iter().filter(|&&b| b).count();
        score + (20 * dark).abs_diff(10 * n * n) / (n * n) * 10
    }
}

fn line_penalty(line: impl Iterator<Item = bool>) -> usize {
    let mut score = 0;
    let mut run = 0;
    let mut window = 0u16;
    for (i, dark) in line.enumerate() {
        run = if (window & 1 != 0) == dark {
            run + 1
        } else {
            1
        };
        score += match run {
            5 => 3,
            6.. => 1,
            _ => 0,
        };
        window = (window << 1 | dark as u16) & 0x7ff;
        if i >= 10 && matches!(window, 0b00001011101 | 0b10111010000) {
            score += 40;
        }
    }
    score
}

fn codewords(bytes: &[u8], wide: bool, capacity: usize, blocks: usize, ecc: usize) -> Vec<u8> {
    // The mode and terminator are each four bits. Pack the byte count and payload between them.
    let mut data = Vec::with_capacity(capacity);
    let count = (bytes.len() as u16).to_be_bytes();
    let mut high = 0x40;
    for &b in count[usize::from(!wide)..].iter().chain(bytes) {
        data.push(high | b >> 4);
        high = b << 4;
    }
    data.push(high);
    data.extend([0xec, 0x11].into_iter().cycle().take(capacity - data.len()));

    // Short blocks come first. Interleave data columns before parity columns.
    let generator = generator(ecc);
    let short = capacity / blocks;
    let mut chunks = Vec::with_capacity(blocks);
    let mut remaining = data.as_slice();
    for i in 0..blocks {
        let len = short + usize::from(i >= blocks - capacity % blocks);
        let (chunk, rest) = remaining.split_at(len);
        chunks.push((chunk, parity(chunk, &generator)));
        remaining = rest;
    }
    let mut out = Vec::with_capacity(capacity + blocks * ecc);
    for i in 0..=short {
        out.extend(chunks.iter().filter_map(|(data, _)| data.get(i)));
    }
    for i in 0..ecc {
        out.extend(chunks.iter().map(|(_, check)| check[i]));
    }
    out
}

// GF(256) with primitive polynomial x^8 + x^4 + x^3 + x^2 + 1.
fn multiply(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0;
    while b != 0 {
        if b & 1 != 0 {
            product ^= a;
        }
        a = (a << 1) ^ if a & 0x80 != 0 { 0x1d } else { 0 };
        b >>= 1;
    }
    product
}

fn generator(degree: usize) -> Vec<u8> {
    let mut poly = vec![1];
    let mut root = 1;
    for _ in 0..degree {
        poly.push(0);
        for j in (1..poly.len()).rev() {
            poly[j] ^= multiply(poly[j - 1], root);
        }
        root = multiply(root, 2);
    }
    poly
}

fn parity(data: &[u8], generator: &[u8]) -> Vec<u8> {
    let mut remainder = vec![0; generator.len() - 1];
    for &byte in data {
        let factor = byte ^ remainder[0];
        remainder.rotate_left(1);
        *remainder.last_mut().unwrap() = 0;
        for (r, &coefficient) in remainder.iter_mut().zip(&generator[1..]) {
            *r ^= multiply(factor, coefficient);
        }
    }
    remainder
}

fn bch(value: usize, degree: usize, polynomial: usize) -> usize {
    let mut remainder = value;
    for _ in 0..degree {
        remainder <<= 1;
        if remainder & (1 << degree) != 0 {
            remainder ^= polynomial;
        }
    }
    value << degree | remainder
}

fn format(size: usize, low: bool, mask: usize, mut set: impl FnMut(usize, usize, bool)) {
    let bits = bch((low as usize) << 3 | mask, 10, 0x537) ^ 0x5412;
    for i in 0..15 {
        let dark = bits & (1 << i) != 0;
        match i {
            0..=5 => set(8, i, dark),
            6..=7 => set(8, i + 1, dark),
            8 => set(7, 8, dark),
            _ => set(14 - i, 8, dark),
        }
        if i < 8 {
            set(size - 1 - i, 8, dark);
        } else {
            set(8, size - 15 + i, dark);
        }
    }
    set(8, size - 8, true);
}

struct Symbol {
    qr: Qr,
    reserved: Vec<bool>,
}

impl Symbol {
    fn set(&mut self, x: usize, y: usize, dark: bool) {
        let index = y * self.qr.size + x;
        self.reserved[index] = true;
        self.qr.modules[index] = dark;
    }

    fn new(version: usize, data: &[u8]) -> Self {
        let n = 17 + 4 * version;
        let mut s = Self {
            qr: Qr {
                size: n,
                modules: vec![false; n * n],
            },
            reserved: vec![false; n * n],
        };
        for i in 0..n {
            s.set(6, i, i % 2 == 0);
            s.set(i, 6, i % 2 == 0);
        }
        for (cx, cy) in [(3usize, 3usize), (3, n - 4), (n - 4, 3)] {
            for y in cy.saturating_sub(4)..=(cy + 4).min(n - 1) {
                for x in cx.saturating_sub(4)..=(cx + 4).min(n - 1) {
                    s.set(x, y, !matches!(x.abs_diff(cx).max(y.abs_diff(cy)), 2 | 4));
                }
            }
        }
        if version > 1 {
            let intervals = version / 7 + 1;
            let step = (n - 13).div_ceil(2 * intervals) * 2;
            let center = |i| {
                if i == 0 {
                    6
                } else {
                    n - 7 - (intervals - i) * step
                }
            };
            for i in 0..=intervals {
                for j in 0..=intervals {
                    if (i == 0 && (j == 0 || j == intervals)) || (j == 0 && i == intervals) {
                        continue;
                    }
                    let (cx, cy) = (center(i), center(j));
                    for y in cy - 2..=cy + 2 {
                        for x in cx - 2..=cx + 2 {
                            s.set(x, y, x.abs_diff(cx).max(y.abs_diff(cy)) != 1);
                        }
                    }
                }
            }
        }
        if version >= 7 {
            let bits = bch(version, 12, 0x1f25);
            for i in 0..18 {
                let (x, y) = (n - 11 + i % 3, i / 3);
                let dark = bits & (1 << i) != 0;
                s.set(x, y, dark);
                s.set(y, x, dark);
            }
        }
        format(n, false, 0, |x, y, dark| s.set(x, y, dark));

        // Zigzag in column pairs, skipping the vertical timing column.
        let mut bit = 0;
        let mut up = true;
        let mut right = n - 1;
        while right > 0 {
            if right == 6 {
                right -= 1;
            }
            for row in 0..n {
                let y = if up { n - 1 - row } else { row };
                for x in [right, right - 1] {
                    let index = y * n + x;
                    if !s.reserved[index] {
                        s.qr.modules[index] = data
                            .get(bit / 8)
                            .is_some_and(|b| b & (0x80 >> (bit % 8)) != 0);
                        bit += 1;
                    }
                }
            }
            up = !up;
            right = right.saturating_sub(2);
        }
        debug_assert_eq!(bit / 8, data.len());
        s
    }

    fn masked(&self, low: bool, mask: usize) -> Qr {
        let mut qr = self.qr.clone();
        let n = qr.size;
        for (i, color) in qr.modules.iter_mut().enumerate() {
            if self.reserved[i] {
                continue;
            }
            let (x, y) = (i % n, i / n);
            *color ^= match mask {
                0 => (x + y) % 2 == 0,
                1 => y % 2 == 0,
                2 => x % 3 == 0,
                3 => (x + y) % 3 == 0,
                4 => (y / 2 + x / 3) % 2 == 0,
                5 => (x * y) % 2 + (x * y) % 3 == 0,
                6 => ((x * y) % 2 + (x * y) % 3) % 2 == 0,
                _ => ((x + y) % 2 + (x * y) % 3) % 2 == 0,
            };
        }
        format(n, low, mask, |x, y, dark| qr.modules[y * n + x] = dark);
        qr
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFER: &str = "https://app.paseo.sh/#offer=eyJ2IjoyLCJzZXJ2ZXJJZCI6ImUxNTczODQ2LWY3ZDQtNDc2NC05NDAyLWNiYjcyYzY4OTk2MCIsImRhZW1vblB1YmxpY0tleUI2NCI6IkFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUE9IiwicmVsYXkiOnsiZW5kcG9pbnQiOiJyZWxheS5wYXNlby5zaDo0NDMiLCJ1c2VUbHMiOnRydWV9LCJtaW5pbXVtU2VjdXJpdHlNb2RlIjoicHJvdGVjdGVkIn0";

    fn short_link() -> String {
        format!(
            "https://app.paseo.sh/#connect=relay%3A%2F%2Frelay.paseo.sh%3A443%2Fdemo%3Fssl%3Dtrue%26key%3D{}",
            "A".repeat(43)
        )
    }

    // FNV-1a of row-major 0/1 bytes from qrcode 1.5.4 with a single byte segment.
    fn fingerprint(qr: &Qr) -> u32 {
        qr.modules
            .iter()
            .fold(2166136261, |h, &b| (h ^ b as u32).wrapping_mul(16777619))
    }

    #[test]
    fn paseo_links_match_reference_symbols_including_selected_masks() {
        let long = OFFER.replace("/#", &format!("/{}#", "x".repeat(500)));
        for (link, n, expected) in [
            (short_link().as_str(), 49, 0x9f816337),
            (OFFER, 69, 0x611fb376),
            (long.as_str(), 97, 0x4ff552c7),
        ] {
            let qr = Qr::encode(link.as_bytes()).unwrap();
            assert_eq!(qr.size, n);
            assert_eq!(fingerprint(&qr), expected);
        }
    }

    #[test]
    fn all_mask_patterns_match_reference_and_lowest_penalty_wins() {
        let words = codewords(short_link().as_bytes(), false, 154, 4, 22);
        let symbol = Symbol::new(8, &words);
        let expected = [
            0xd34ca343, 0x2ab86520, 0x36c8811d, 0x9f816337, 0xe2d16f2d, 0xae8079fc, 0x77fad40f,
            0x6eea8649,
        ];
        let best = Qr::encode(short_link().as_bytes()).unwrap();
        for (mask, hash) in expected.into_iter().enumerate() {
            let qr = symbol.masked(false, mask);
            assert_eq!(fingerprint(&qr), hash, "mask {mask}");
            assert!(best.penalty() <= qr.penalty());
        }
        assert_eq!(line_penalty([true; 7].into_iter()), 5);
        assert_eq!(line_penalty("10111010000".bytes().map(|b| b == b'1')), 40);
    }

    #[test]
    fn finders_separators_timing_and_alignment() {
        let qr = Qr::encode(short_link().as_bytes()).unwrap();
        for (x0, y0) in [(0, 0), (42, 0), (0, 42)] {
            for (y, row) in [127, 65, 93, 93, 93, 65, 127].into_iter().enumerate() {
                for x in 0..7 {
                    assert_eq!(qr.dark(x0 + x, y0 + y), row & (1 << x) != 0);
                }
            }
        }
        for i in 0..8 {
            assert!(!qr.dark(7, i) && !qr.dark(i, 7));
        }
        for i in 8..41 {
            assert_eq!(qr.dark(6, i), i % 2 == 0);
            assert_eq!(qr.dark(i, 6), i % 2 == 0);
        }
        for (cx, cy) in [(6, 24), (24, 6), (24, 24), (24, 42), (42, 24), (42, 42)] {
            for (y, row) in [31, 17, 21, 17, 31].into_iter().enumerate() {
                for x in 0..5 {
                    assert_eq!(qr.dark(cx - 2 + x, cy - 2 + y), row & (1 << x) != 0);
                }
            }
        }
    }

    #[test]
    fn format_and_version_information_appear_twice() {
        let qr = Qr::encode(short_link().as_bytes()).unwrap();
        // Version 8, level M, mask 3.
        let primary = [
            (8, 0),
            (8, 1),
            (8, 2),
            (8, 3),
            (8, 4),
            (8, 5),
            (8, 7),
            (8, 8),
            (7, 8),
            (5, 8),
            (4, 8),
            (3, 8),
            (2, 8),
            (1, 8),
            (0, 8),
        ];
        for (i, (x, y)) in primary.into_iter().enumerate() {
            let bit = 0x5b4b & (1 << i) != 0;
            assert_eq!(qr.dark(x, y), bit);
            assert_eq!(
                if i < 8 {
                    qr.dark(48 - i, 8)
                } else {
                    qr.dark(8, 34 + i)
                },
                bit
            );
        }
        assert!(qr.dark(8, 41));
        for i in 0..18 {
            let bit = 0x85bc & (1 << i) != 0;
            assert_eq!(qr.dark(38 + i % 3, i / 3), bit);
            assert_eq!(qr.dark(i / 3, 38 + i % 3), bit);
        }
    }

    #[test]
    fn byte_capacity_boundaries_and_arbitrary_inputs() {
        assert_eq!(Qr::encode(&[]).unwrap().size, 21);
        let capacities = [
            14, 26, 42, 62, 84, 106, 122, 152, 180, 213, 251, 287, 331, 362, 412, 450, 504, 560,
            624, 666,
        ];
        for (i, len) in capacities.into_iter().enumerate() {
            assert_eq!(Qr::encode(&vec![0xff; len]).unwrap().size, 21 + i * 4);
        }
        for (len, n) in [
            (667, 89),
            (718, 89),
            (719, 93),
            (792, 93),
            (793, 97),
            (858, 97),
        ] {
            assert_eq!(Qr::encode(&vec![0; len]).unwrap().size, n);
        }
        assert!(Qr::encode(&[0; 859]).is_none());
        assert!(Qr::encode(&vec![0; 1_000_000]).is_none());
    }

    #[test]
    fn reed_solomon_parity_for_version_one_m() {
        // HELLO WORLD alphanumeric data codewords, independent of segment packing.
        let data = [
            32, 91, 11, 120, 209, 114, 220, 77, 67, 64, 236, 17, 236, 17, 236, 17,
        ];
        assert_eq!(
            parity(&data, &generator(10)),
            [196, 35, 39, 119, 235, 215, 231, 226, 93, 23]
        );
    }
}
