//! Byte reads and variable-length integer and string writes.

pub(super) struct ByteReader<'a> {
    buf: &'a [u8],
    pub(super) pos: usize,
}

impl<'a> ByteReader<'a> {
    #[inline(always)]
    pub(super) fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    #[inline(always)]
    pub(super) fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    #[inline(always)]
    pub(super) fn u8(&mut self) -> Result<u8, &'static str> {
        let b = *self.buf.get(self.pos).ok_or("truncated u8")?;
        self.pos += 1;
        Ok(b)
    }

    #[inline(always)]
    pub(super) fn varuint(&mut self) -> Result<u64, &'static str> {
        let b0 = self.u8()?;
        if b0 < 0x80 {
            return Ok(b0 as u64);
        }
        let mut result = (b0 & 0x7f) as u64;
        let mut shift = 7u32;
        while shift < 64 {
            let b = self.u8()?;
            result |= ((b & 0x7f) as u64) << shift;
            if b < 0x80 {
                return Ok(result);
            }
            shift += 7;
        }
        Err("varuint overflow")
    }

    #[inline(always)]
    pub(super) fn varsint(&mut self) -> Result<i64, &'static str> {
        let zz = self.varuint()?;
        Ok(((zz >> 1) as i64) ^ (-((zz & 1) as i64)))
    }

    #[inline]
    pub(super) fn f64(&mut self) -> Result<f64, &'static str> {
        let end = self.pos.checked_add(8).ok_or("truncated f64")?;
        let bytes: [u8; 8] = self
            .buf
            .get(self.pos..end)
            .ok_or("truncated f64")?
            .try_into()
            .unwrap();
        self.pos = end;
        Ok(f64::from_le_bytes(bytes))
    }

    #[inline(always)]
    pub(super) fn slice(&mut self, len: usize) -> Result<&'a [u8], &'static str> {
        let end = self.pos.checked_add(len).ok_or("truncated slice")?;
        let s = self.buf.get(self.pos..end).ok_or("truncated slice")?;
        self.pos = end;
        Ok(s)
    }

    #[inline(always)]
    pub(super) fn utf8_str(&mut self, len: usize) -> Result<&'a str, &'static str> {
        let bytes = self.slice(len)?;
        std::str::from_utf8(bytes).map_err(|_| "invalid utf-8")
    }

    #[inline(always)]
    pub(super) fn raw_str(&mut self) -> Result<String, &'static str> {
        let len = self.varuint()? as usize;
        if len == 0 {
            return Ok(String::new());
        }
        Ok(self.utf8_str(len)?.to_owned())
    }
}

#[inline(always)]
pub(super) fn write_varuint(out: &mut Vec<u8>, mut v: u64) {
    if v < 0x80 {
        out.push(v as u8);
        return;
    }
    while v >= 0x80 {
        out.push(((v as u8) & 0x7f) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

#[inline(always)]
pub(super) fn write_varsint(out: &mut Vec<u8>, v: i64) {
    let zz = ((v << 1) ^ (v >> 63)) as u64;
    write_varuint(out, zz);
}

#[inline]
pub(super) fn write_raw_str(out: &mut Vec<u8>, s: &str) {
    write_varuint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}
