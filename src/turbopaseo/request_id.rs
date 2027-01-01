//! Sequential request ID deltas, kept out of the string tables.

use super::bytes::{ByteReader, write_raw_str, write_varuint};
use super::intern::empty_arc;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct ReqIdState {
    last_prefix: String,
    last_num: u64,
    scratch: String,
}

impl ReqIdState {
    #[inline]
    pub(super) fn write(&mut self, out: &mut Vec<u8>, s: &str) {
        let b = s.as_bytes();
        let len = b.len();
        if len == 0 {
            out.push(0x00);
            return;
        }
        let mut split = len;
        while split > 0 && b[split - 1].is_ascii_digit() {
            split -= 1;
        }
        let digits = len - split;
        if (1..=15).contains(&digits) && (digits == 1 || b[split] != b'0') {
            let mut num = 0u64;
            for &ch in &b[split..] {
                num = num * 10 + (ch - b'0') as u64;
            }
            let prefix = &s[..split];
            if prefix == self.last_prefix {
                if num == self.last_num.wrapping_add(1) {
                    self.last_num = num;
                    out.push(0x01);
                    return;
                }
                self.last_num = num;
                out.push(0x02);
                write_varuint(out, num);
                return;
            }
            self.last_prefix.clear();
            self.last_prefix.push_str(prefix);
            self.last_num = num;
            out.push(0x03);
            write_raw_str(out, prefix);
            write_varuint(out, num);
            return;
        }
        out.push(0x04);
        write_raw_str(out, s);
    }

    #[inline(always)]
    fn format_into_scratch(&mut self) -> &str {
        use std::fmt::Write;
        self.scratch.clear();
        self.scratch.push_str(&self.last_prefix);
        let _ = write!(&mut self.scratch, "{}", self.last_num);
        &self.scratch
    }

    #[inline(always)]
    pub(super) fn read_str(&mut self, r: &mut ByteReader<'_>) -> Result<String, &'static str> {
        match r.u8()? {
            0x00 => Ok(String::new()),
            0x01 => {
                self.last_num = self.last_num.wrapping_add(1);
                Ok(self.format_into_scratch().to_owned())
            }
            0x02 => {
                self.last_num = r.varuint()?;
                Ok(self.format_into_scratch().to_owned())
            }
            0x03 => {
                let len = r.varuint()? as usize;
                let pref = r.utf8_str(len)?;
                self.last_prefix.clear();
                self.last_prefix.push_str(pref);
                self.last_num = r.varuint()?;
                Ok(self.format_into_scratch().to_owned())
            }
            0x04 => r.raw_str(),
            _ => Err("invalid reqId tag"),
        }
    }

    #[inline(always)]
    pub(super) fn read_arc(&mut self, r: &mut ByteReader<'_>) -> Result<Arc<str>, &'static str> {
        match r.u8()? {
            0x00 => Ok(empty_arc()),
            0x01 => {
                self.last_num = self.last_num.wrapping_add(1);
                Ok(Arc::from(self.format_into_scratch()))
            }
            0x02 => {
                self.last_num = r.varuint()?;
                Ok(Arc::from(self.format_into_scratch()))
            }
            0x03 => {
                let len = r.varuint()? as usize;
                let pref = r.utf8_str(len)?;
                self.last_prefix.clear();
                self.last_prefix.push_str(pref);
                self.last_num = r.varuint()?;
                Ok(Arc::from(self.format_into_scratch()))
            }
            0x04 => {
                let len = r.varuint()? as usize;
                Ok(Arc::from(r.utf8_str(len)?))
            }
            _ => Err("invalid reqId tag"),
        }
    }

    #[inline(always)]
    pub(super) fn read_ref<'s, 'b: 's>(&'s mut self, r: &mut ByteReader<'b>) -> Result<&'s str, &'static str> {
        match r.u8()? {
            0x00 => Ok(""),
            0x01 => {
                self.last_num = self.last_num.wrapping_add(1);
                Ok(self.format_into_scratch())
            }
            0x02 => {
                self.last_num = r.varuint()?;
                Ok(self.format_into_scratch())
            }
            0x03 => {
                let len = r.varuint()? as usize;
                let pref = r.utf8_str(len)?;
                self.last_prefix.clear();
                self.last_prefix.push_str(pref);
                self.last_num = r.varuint()?;
                Ok(self.format_into_scratch())
            }
            0x04 => {
                let len = r.varuint()? as usize;
                r.utf8_str(len)
            }
            _ => Err("invalid reqId tag"),
        }
    }
}
