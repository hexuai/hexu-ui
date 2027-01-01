use super::wire::{TP3_LZ4_MAX_BYTES, TP3_STATIC_DICT};

const TP3_STREAM_DICT_WINDOW: usize = 65536;

pub(super) fn lz4_decompress_block(
    src: &[u8],
    dst: &mut Vec<u8>,
    expected_len: usize,
) -> Result<(), &'static str> {
    dst.clear();
    dst.reserve(expected_len);
    let src_len = src.len();
    let mut ip = 0usize;
    while ip < src_len {
        let token = src[ip];
        ip += 1;
        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                let b = *src.get(ip).ok_or("truncated lz4 literal len")?;
                ip += 1;
                lit_len = lit_len.checked_add(b as usize).ok_or("lz4 literal overflow")?;
                if b != 255 {
                    break;
                }
            }
        }
        let lit_end = ip.checked_add(lit_len).ok_or("lz4 literal bounds")?;
        if lit_end > src_len || dst.len() + lit_len > expected_len {
            return Err("invalid lz4 literal bounds");
        }
        if lit_len > 0 {
            dst.extend_from_slice(&src[ip..lit_end]);
            ip = lit_end;
        }
        if ip >= src_len {
            break;
        }
        if ip + 2 > src_len {
            return Err("truncated lz4 offset");
        }
        let offset = u16::from_le_bytes([src[ip], src[ip + 1]]) as usize;
        ip += 2;
        if offset == 0 || offset > dst.len() {
            return Err("invalid lz4 offset");
        }
        let mut match_len = (token & 0x0f) as usize + 4;
        if (token & 0x0f) == 15 {
            loop {
                let b = *src.get(ip).ok_or("truncated lz4 match len")?;
                ip += 1;
                match_len = match_len.checked_add(b as usize).ok_or("lz4 match overflow")?;
                if b != 255 {
                    break;
                }
            }
        }
        if dst.len() + match_len > expected_len {
            return Err("lz4 output overflow");
        }
        let match_start = dst.len() - offset;
        lz4_copy_match(dst, match_start, offset, match_len);
    }
    if dst.len() != expected_len {
        return Err("lz4 decompressed length mismatch");
    }
    Ok(())
}

pub(super) fn lz4_compress_block(src: &[u8], out: &mut Vec<u8>) {
    out.clear();
    let src_len = src.len();
    out.reserve(src_len + (src_len >> 8) + 16);
    let mut hash_table = [-1i32; 4096];
    let mut ip = 0usize;
    let mut anchor = 0usize;
    let mflimit = src_len.saturating_sub(12);
    let matchlimit = src_len.saturating_sub(5);

    while ip < mflimit {
        let v = u32::from_le_bytes([src[ip], src[ip + 1], src[ip + 2], src[ip + 3]]);
        let h = ((v.wrapping_mul(2654435761)) >> 20) as usize & 4095;
        let ref_pos = hash_table[h];
        hash_table[h] = ip as i32;
        if ref_pos >= 0 {
            let r = ref_pos as usize;
            let offset = ip - r;
            if offset < 65535 && src[r..r + 4] == src[ip..ip + 4] {
                let mlen = lz4_match_len(src, r, ip, matchlimit);
                let lit_len = ip - anchor;
                let token_pos = out.len();
                let mut tok = (lit_len.min(15) as u8) << 4;
                out.push(0);
                if lit_len >= 15 {
                    let mut rem = lit_len - 15;
                    while rem >= 255 {
                        out.push(255);
                        rem -= 255;
                    }
                    out.push(rem as u8);
                }
                if lit_len > 0 {
                    out.extend_from_slice(&src[anchor..ip]);
                }
                out.extend_from_slice(&(offset as u16).to_le_bytes());
                let ml = mlen - 4;
                tok |= ml.min(15) as u8;
                out[token_pos] = tok;
                if ml >= 15 {
                    let mut rem = ml - 15;
                    while rem >= 255 {
                        out.push(255);
                        rem -= 255;
                    }
                    out.push(rem as u8);
                }
                ip += mlen;
                anchor = ip;
                continue;
            }
        }
        ip += 1 + ((ip - anchor) >> 6);
    }

    let lit_len = src_len - anchor;
    out.push((lit_len.min(15) as u8) << 4);
    if lit_len >= 15 {
        let mut rem = lit_len - 15;
        while rem >= 255 {
            out.push(255);
            rem -= 255;
        }
        out.push(rem as u8);
    }
    if lit_len > 0 {
        out.extend_from_slice(&src[anchor..src_len]);
    }
}

/// Word-wide 8-byte match length extension for LZ4 compression.
#[inline(always)]
fn lz4_match_len(buf: &[u8], r: usize, ip: usize, matchlimit: usize) -> usize {
    let mut mlen = 4usize;
    while ip + mlen + 8 <= matchlimit {
        let a = u64::from_ne_bytes(buf[r + mlen..r + mlen + 8].try_into().unwrap());
        let b = u64::from_ne_bytes(buf[ip + mlen..ip + mlen + 8].try_into().unwrap());
        let diff = a ^ b;
        if diff != 0 {
            #[cfg(target_endian = "little")]
            let matched = (diff.trailing_zeros() >> 3) as usize;
            #[cfg(target_endian = "big")]
            let matched = (diff.leading_zeros() >> 3) as usize;
            return mlen + matched;
        }
        mlen += 8;
    }
    while ip + mlen < matchlimit && buf[r + mlen] == buf[ip + mlen] {
        mlen += 1;
    }
    mlen
}

/// Fast overlapping/non-overlapping LZ4 match append using slice doubling when offset < match_len.
#[inline(always)]
fn lz4_copy_match(dst: &mut Vec<u8>, match_start: usize, offset: usize, mut match_len: usize) {
    if offset >= match_len {
        dst.extend_from_within(match_start..match_start + match_len);
        return;
    }
    if offset == 1 {
        let b = dst[match_start];
        dst.resize(dst.len() + match_len, b);
        return;
    }
    // Doubling slice copy: O(log(match_len)) memcpy calls instead of byte-by-byte loop
    let mut copied = offset;
    dst.extend_from_within(match_start..match_start + offset);
    match_len -= offset;
    while match_len > 0 {
        let chunk = copied.min(match_len);
        dst.extend_from_within(match_start..match_start + chunk);
        copied += chunk;
        match_len -= chunk;
    }
}

/// Rolling 64 KiB LZ4 stream decoder backed by a 128 KiB double-buffer so compaction
/// runs once per 64 KiB instead of `memmove`ing 64 KiB on every live frame.
pub(super) struct Lz4StreamDecoder {
    hist: Vec<u8>,
}

const TP3_STREAM_DICT_CAP: usize = TP3_STREAM_DICT_WINDOW * 2;

impl Lz4StreamDecoder {
    pub(super) fn new() -> Self {
        let mut hist = Vec::with_capacity(TP3_STREAM_DICT_CAP);
        hist.extend_from_slice(TP3_STATIC_DICT);
        Self { hist }
    }

    #[inline]
    pub(super) fn append_history(&mut self, data: &[u8]) {
        let len = data.len();
        if len == 0 {
            return;
        }
        if len >= TP3_STREAM_DICT_WINDOW {
            self.hist.clear();
            self.hist
                .extend_from_slice(&data[len - TP3_STREAM_DICT_WINDOW..]);
            return;
        }
        if self.hist.len() + len > TP3_STREAM_DICT_CAP {
            let cur = self.hist.len();
            let keep = cur.min(TP3_STREAM_DICT_WINDOW);
            self.hist.copy_within(cur - keep..cur, 0);
            self.hist.truncate(keep);
        }
        self.hist.extend_from_slice(data);
    }

    pub(super) fn decompress_and_advance(
        &mut self,
        src: &[u8],
        dst: &mut Vec<u8>,
        expected_len: usize,
    ) -> Result<(), &'static str> {
        dst.clear();
        dst.reserve(expected_len);
        let hist = &self.hist;
        let hist_len = hist.len();
        let src_len = src.len();
        let mut ip = 0usize;

        while ip < src_len {
            let token = src[ip];
            ip += 1;
            let mut lit_len = (token >> 4) as usize;
            if lit_len == 15 {
                loop {
                    if ip >= src_len {
                        return Err("truncated lz4 literal length");
                    }
                    let b = src[ip] as usize;
                    ip += 1;
                    lit_len += b;
                    if b != 255 {
                        break;
                    }
                }
            }
            if ip + lit_len > src_len || dst.len() + lit_len > expected_len {
                return Err("lz4 literal out of bounds");
            }
            if lit_len > 0 {
                dst.extend_from_slice(&src[ip..ip + lit_len]);
                ip += lit_len;
            }
            if ip >= src_len {
                break;
            }
            if ip + 2 > src_len {
                return Err("truncated lz4 offset");
            }
            let offset = u16::from_le_bytes([src[ip], src[ip + 1]]) as usize;
            ip += 2;
            if offset == 0 || offset > dst.len() + hist_len {
                return Err("invalid lz4 dict offset");
            }
            let mut match_len = (token & 0x0f) as usize + 4;
            if (token & 0x0f) == 15 {
                loop {
                    if ip >= src_len {
                        return Err("truncated lz4 match length");
                    }
                    let b = src[ip] as usize;
                    ip += 1;
                    match_len += b;
                    if b != 255 {
                        break;
                    }
                }
            }
            if dst.len() + match_len > expected_len {
                return Err("lz4 output overflow");
            }
            let op = dst.len();
            if offset <= op {
                lz4_copy_match(dst, op - offset, offset, match_len);
            } else {
                let from_hist = offset - op;
                let hist_start = hist_len - from_hist;
                let copy_from_hist = match_len.min(from_hist);
                dst.extend_from_slice(&hist[hist_start..hist_start + copy_from_hist]);
                let rem = match_len - copy_from_hist;
                if rem > 0 {
                    lz4_copy_match(dst, 0, dst.len(), rem);
                }
            }
        }
        if dst.len() != expected_len {
            return Err("lz4 dict decompressed length mismatch");
        }
        self.append_history(dst);
        Ok(())
    }
}

/// Rolling 64 KiB LZ4 stream encoder pre-seeded with `TP3_STATIC_DICT`.
pub(super) struct Lz4StreamEncoder {
    win: Vec<u8>,
    hash: [u32; 4096],
}

impl Lz4StreamEncoder {
    pub(super) fn new() -> Self {
        let mut enc = Self {
            win: Vec::with_capacity(TP3_STREAM_DICT_WINDOW + 16384),
            hash: [0u32; 4096],
        };
        enc.win.extend_from_slice(TP3_STATIC_DICT);
        enc.seed_range(0, enc.win.len(), 1);
        enc
    }

    fn seed_range(&mut self, from: usize, to: usize, stride: usize) {
        if to < 4 {
            return;
        }
        let limit = to - 4;
        let mut p = from;
        while p <= limit {
            let v = u32::from_le_bytes([
                self.win[p],
                self.win[p + 1],
                self.win[p + 2],
                self.win[p + 3],
            ]);
            let h = ((v.wrapping_mul(2654435761)) >> 20) as usize & 4095;
            self.hash[h] = (p + 1) as u32;
            p += stride;
        }
    }

    fn ensure_space(&mut self, src_len: usize) {
        if self.win.len() + src_len <= TP3_STREAM_DICT_WINDOW + TP3_LZ4_MAX_BYTES {
            return;
        }
        let keep = self.win.len().min(TP3_STREAM_DICT_WINDOW);
        let drop_n = self.win.len() - keep;
        self.win.drain(..drop_n);
        self.hash.fill(0);
        let start = keep.saturating_sub(8192);
        self.seed_range(start, keep, 2);
    }

    pub(super) fn record_uncompressed(&mut self, src: &[u8]) {
        if src.is_empty() || src.len() > TP3_LZ4_MAX_BYTES {
            return;
        }
        self.ensure_space(src.len());
        let start = self.win.len();
        self.win.extend_from_slice(src);
        let end = self.win.len();
        self.seed_range(start, end, if src.len() <= 256 { 2 } else { 4 });
    }

    pub(super) fn compress_and_advance(&mut self, src: &[u8], out: &mut Vec<u8>) {
        out.clear();
        self.ensure_space(src.len());
        let start = self.win.len();
        self.win.extend_from_slice(src);
        let end = self.win.len();
        out.reserve(src.len() + (src.len() >> 8) + 16);

        let win = &self.win;
        let mut ip = start;
        let mut anchor = start;
        let mflimit = end.saturating_sub(12);
        let matchlimit = end.saturating_sub(5);

        while ip < mflimit {
            let v = u32::from_le_bytes([win[ip], win[ip + 1], win[ip + 2], win[ip + 3]]);
            let h = ((v.wrapping_mul(2654435761)) >> 20) as usize & 4095;
            let entry = self.hash[h];
            self.hash[h] = (ip + 1) as u32;
            if entry != 0 {
                let r = (entry - 1) as usize;
                if r < ip && ip - r <= 65535 && win[r..r + 4] == win[ip..ip + 4] {
                    let mlen = lz4_match_len(win, r, ip, matchlimit);
                    let lit_len = ip - anchor;
                    let offset = ip - r;
                    let token_pos = out.len();
                    let mut tok = (lit_len.min(15) as u8) << 4;
                    out.push(0);
                    if lit_len >= 15 {
                        let mut rem = lit_len - 15;
                        while rem >= 255 {
                            out.push(255);
                            rem -= 255;
                        }
                        out.push(rem as u8);
                    }
                    if lit_len > 0 {
                        out.extend_from_slice(&win[anchor..ip]);
                    }
                    out.extend_from_slice(&(offset as u16).to_le_bytes());
                    let ml = mlen - 4;
                    tok |= ml.min(15) as u8;
                    out[token_pos] = tok;
                    if ml >= 15 {
                        let mut rem = ml - 15;
                        while rem >= 255 {
                            out.push(255);
                            rem -= 255;
                        }
                        out.push(rem as u8);
                    }
                    ip += mlen;
                    anchor = ip;
                    continue;
                }
            }
            ip += 1 + ((ip - anchor) >> 6);
        }

        let lit_len = end - anchor;
        out.push((lit_len.min(15) as u8) << 4);
        if lit_len >= 15 {
            let mut rem = lit_len - 15;
            while rem >= 255 {
                out.push(255);
                rem -= 255;
            }
            out.push(rem as u8);
        }
        if lit_len > 0 {
            out.extend_from_slice(&win[anchor..end]);
        }
    }
}
