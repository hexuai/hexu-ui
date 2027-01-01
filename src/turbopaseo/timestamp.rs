use super::bytes::{ByteReader, write_varsint};
use super::intern::{InternDecoder, InternEncoder, InternSlotRef};
use std::sync::Arc;

/// Compact timestamp representation that avoids eager calendar formatting and
/// heap allocation on hot streaming and delta paths, while formatting to exact
/// ISO-8601 strings on demand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TpTimestamp {
    Empty,
    EpochMs(i64),
    EpochSec(i64),
    Text(Arc<str>),
}

impl TpTimestamp {
    #[inline]
    pub fn to_iso_string(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::EpochMs(ms) => format_iso_ms(*ms),
            Self::EpochSec(sec) => format_iso_sec(*sec),
            Self::Text(s) => s.as_ref().to_owned(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum TpTimestampRef<'a> {
    Empty,
    EpochMs(i64),
    EpochSec(i64),
    Text(&'a str),
}

impl<'a> TpTimestampRef<'a> {
    #[inline]
    pub fn to_iso_string(self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::EpochMs(ms) => format_iso_ms(ms),
            Self::EpochSec(sec) => format_iso_sec(sec),
            Self::Text(s) => s.to_owned(),
        }
    }

    #[inline]
    pub fn to_owned_tp(self) -> TpTimestamp {
        match self {
            Self::Empty => TpTimestamp::Empty,
            Self::EpochMs(ms) => TpTimestamp::EpochMs(ms),
            Self::EpochSec(sec) => TpTimestamp::EpochSec(sec),
            Self::Text(s) => TpTimestamp::Text(Arc::from(s)),
        }
    }
}

// Fast Integer UTC Calendar (Howard Hinnant algorithm)
#[inline]
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let yr = if m <= 2 { y - 1 } else { y };
    let era = yr.div_euclid(400);
    let yoe = yr - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[inline]
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

#[inline]
fn format_iso_ms_buf(ms: i64) -> [u8; 24] {
    let secs = ms.div_euclid(1000);
    let sub_ms = ms.rem_euclid(1000) as u32;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400) as u32;
    let (y, mo, d) = civil_from_days(days);
    let h = sod / 3600;
    let mi = (sod % 3600) / 60;
    let s = sod % 60;
    let y = y.clamp(0, 9999) as u32;
    [
        b'0' + (y / 1000) as u8,
        b'0' + ((y / 100) % 10) as u8,
        b'0' + ((y / 10) % 10) as u8,
        b'0' + (y % 10) as u8,
        b'-',
        b'0' + (mo / 10) as u8,
        b'0' + (mo % 10) as u8,
        b'-',
        b'0' + (d / 10) as u8,
        b'0' + (d % 10) as u8,
        b'T',
        b'0' + (h / 10) as u8,
        b'0' + (h % 10) as u8,
        b':',
        b'0' + (mi / 10) as u8,
        b'0' + (mi % 10) as u8,
        b':',
        b'0' + (s / 10) as u8,
        b'0' + (s % 10) as u8,
        b'.',
        b'0' + (sub_ms / 100) as u8,
        b'0' + ((sub_ms / 10) % 10) as u8,
        b'0' + (sub_ms % 10) as u8,
        b'Z',
    ]
}

#[inline]
fn format_iso_sec_buf(secs: i64) -> [u8; 20] {
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400) as u32;
    let (y, mo, d) = civil_from_days(days);
    let h = sod / 3600;
    let mi = (sod % 3600) / 60;
    let s = sod % 60;
    let y = y.clamp(0, 9999) as u32;
    [
        b'0' + (y / 1000) as u8,
        b'0' + ((y / 100) % 10) as u8,
        b'0' + ((y / 10) % 10) as u8,
        b'0' + (y % 10) as u8,
        b'-',
        b'0' + (mo / 10) as u8,
        b'0' + (mo % 10) as u8,
        b'-',
        b'0' + (d / 10) as u8,
        b'0' + (d % 10) as u8,
        b'T',
        b'0' + (h / 10) as u8,
        b'0' + (h % 10) as u8,
        b':',
        b'0' + (mi / 10) as u8,
        b'0' + (mi % 10) as u8,
        b':',
        b'0' + (s / 10) as u8,
        b'0' + (s % 10) as u8,
        b'Z',
    ]
}

#[inline]
pub(crate) fn format_iso_ms(ms: i64) -> String {
    let buf = format_iso_ms_buf(ms);
    // SAFETY: all 24 bytes are ASCII digits and punctuation.
    unsafe { std::str::from_utf8_unchecked(&buf) }.to_owned()
}

#[inline]
pub(super) fn format_iso_sec(secs: i64) -> String {
    let buf = format_iso_sec_buf(secs);
    // SAFETY: all 20 bytes are ASCII digits and punctuation.
    unsafe { std::str::from_utf8_unchecked(&buf) }.to_owned()
}

pub(super) fn parse_iso_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 24
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'.'
        || b[23] != b'Z'
    {
        return None;
    }
    let d2 = |i: usize| -> Option<i64> {
        let a = b[i].checked_sub(b'0')?;
        let c = b[i + 1].checked_sub(b'0')?;
        (a <= 9 && c <= 9).then_some((a * 10 + c) as i64)
    };
    let y = d2(0)? * 100 + d2(2)?;
    let mo = d2(5)?;
    let d = d2(8)?;
    let h = d2(11)?;
    let mi = d2(14)?;
    let se = d2(17)?;
    let ms = d2(20)? * 10 + (b[22].checked_sub(b'0').filter(|&x| x <= 9)? as i64);
    if !(1970..=9999).contains(&y)
        || !(1..=12).contains(&mo)
        || !(1..=31).contains(&d)
        || h > 23
        || mi > 59
        || se > 59
    {
        return None;
    }
    Some((days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se) * 1000 + ms)
}

pub(super) fn parse_iso_sec(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'Z'
    {
        return None;
    }
    let d2 = |i: usize| -> Option<i64> {
        let a = b[i].checked_sub(b'0')?;
        let c = b[i + 1].checked_sub(b'0')?;
        (a <= 9 && c <= 9).then_some((a * 10 + c) as i64)
    };
    let y = d2(0)? * 100 + d2(2)?;
    let mo = d2(5)?;
    let d = d2(8)?;
    let h = d2(11)?;
    let mi = d2(14)?;
    let se = d2(17)?;
    if !(1970..=9999).contains(&y)
        || !(1..=12).contains(&mo)
        || !(1..=31).contains(&d)
        || h > 23
        || mi > 59
        || se > 59
    {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se)
}

#[derive(Default)]
pub(super) struct TimestampState {
    last_ms: i64,
    last_ms_buf: [u8; 24],
    last_ms_valid: bool,
    last_sec: i64,
    last_sec_buf: [u8; 20],
    last_sec_valid: bool,
}

impl TimestampState {
    #[inline]
    pub(super) fn write(&mut self, out: &mut Vec<u8>, intern: &mut InternEncoder, s: &str) {
        if s.is_empty() {
            out.push(0x00);
            return;
        }
        if s.len() == 24 {
            if self.last_ms_valid && s.as_bytes() == &self.last_ms_buf {
                out.push(0x02);
                return;
            }
            if let Some(ms) = parse_iso_ms(s) {
                let delta = ms - self.last_ms;
                self.last_ms = ms;
                self.last_ms_buf.copy_from_slice(s.as_bytes());
                self.last_ms_valid = true;
                out.push(0x01);
                write_varsint(out, delta);
                return;
            }
        } else if s.len() == 20 {
            if self.last_sec_valid && s.as_bytes() == &self.last_sec_buf {
                out.push(0x05);
                return;
            }
            if let Some(sec) = parse_iso_sec(s) {
                let delta = sec - self.last_sec;
                self.last_sec = sec;
                self.last_sec_buf.copy_from_slice(s.as_bytes());
                self.last_sec_valid = true;
                out.push(0x04);
                write_varsint(out, delta);
                return;
            }
        }
        out.push(0x03);
        intern.write(out, s);
    }

    #[inline(always)]
    pub(super) fn read_tp(
        &mut self,
        r: &mut ByteReader<'_>,
        intern: &mut InternDecoder,
    ) -> Result<TpTimestamp, &'static str> {
        match r.u8()? {
            0x00 => Ok(TpTimestamp::Empty),
            0x01 => {
                let delta = r.varsint()?;
                self.last_ms = self.last_ms.wrapping_add(delta);
                self.last_ms_valid = false;
                Ok(TpTimestamp::EpochMs(self.last_ms))
            }
            0x02 => Ok(TpTimestamp::EpochMs(self.last_ms)),
            0x03 => Ok(TpTimestamp::Text(intern.read_arc(r)?)),
            0x04 => {
                let delta = r.varsint()?;
                self.last_sec = self.last_sec.wrapping_add(delta);
                self.last_sec_valid = false;
                Ok(TpTimestamp::EpochSec(self.last_sec))
            }
            0x05 => Ok(TpTimestamp::EpochSec(self.last_sec)),
            _ => Err("invalid timestamp tag"),
        }
    }

    #[inline(always)]
    pub(super) fn read_tp_slot<'a>(
        &mut self,
        r: &mut ByteReader<'a>,
        intern: &mut InternDecoder,
    ) -> Result<TpTimestampSlot<'a>, &'static str> {
        match r.u8()? {
            0x00 => Ok(TpTimestampSlot::Empty),
            0x01 => {
                let delta = r.varsint()?;
                self.last_ms = self.last_ms.wrapping_add(delta);
                self.last_ms_valid = false;
                Ok(TpTimestampSlot::EpochMs(self.last_ms))
            }
            0x02 => Ok(TpTimestampSlot::EpochMs(self.last_ms)),
            0x03 => Ok(TpTimestampSlot::Text(intern.read_ref(r)?)),
            0x04 => {
                let delta = r.varsint()?;
                self.last_sec = self.last_sec.wrapping_add(delta);
                self.last_sec_valid = false;
                Ok(TpTimestampSlot::EpochSec(self.last_sec))
            }
            0x05 => Ok(TpTimestampSlot::EpochSec(self.last_sec)),
            _ => Err("invalid timestamp tag"),
        }
    }

    #[inline(always)]
    pub(super) fn read(
        &mut self,
        r: &mut ByteReader<'_>,
        intern: &mut InternDecoder,
    ) -> Result<String, &'static str> {
        match r.u8()? {
            0x00 => Ok(String::new()),
            0x01 => {
                let delta = r.varsint()?;
                self.last_ms = self.last_ms.wrapping_add(delta);
                self.last_ms_buf = format_iso_ms_buf(self.last_ms);
                self.last_ms_valid = true;
                // SAFETY: all 24 bytes are ASCII digits and punctuation.
                Ok(unsafe { std::str::from_utf8_unchecked(&self.last_ms_buf) }.to_owned())
            }
            0x02 => {
                if !self.last_ms_valid {
                    self.last_ms_buf = format_iso_ms_buf(self.last_ms);
                    self.last_ms_valid = true;
                }
                Ok(unsafe { std::str::from_utf8_unchecked(&self.last_ms_buf) }.to_owned())
            }
            0x03 => intern.read_str(r),
            0x04 => {
                let delta = r.varsint()?;
                self.last_sec = self.last_sec.wrapping_add(delta);
                self.last_sec_buf = format_iso_sec_buf(self.last_sec);
                self.last_sec_valid = true;
                Ok(unsafe { std::str::from_utf8_unchecked(&self.last_sec_buf) }.to_owned())
            }
            0x05 => {
                if !self.last_sec_valid {
                    self.last_sec_buf = format_iso_sec_buf(self.last_sec);
                    self.last_sec_valid = true;
                }
                Ok(unsafe { std::str::from_utf8_unchecked(&self.last_sec_buf) }.to_owned())
            }
            _ => Err("invalid timestamp tag"),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum TpTimestampSlot<'a> {
    Empty,
    EpochMs(i64),
    EpochSec(i64),
    Text(InternSlotRef<'a>),
}

impl<'a> TpTimestampSlot<'a> {
    #[inline(always)]
    pub(super) fn resolve(self, intern: &'a InternDecoder) -> TpTimestampRef<'a> {
        match self {
            Self::Empty => TpTimestampRef::Empty,
            Self::EpochMs(ms) => TpTimestampRef::EpochMs(ms),
            Self::EpochSec(sec) => TpTimestampRef::EpochSec(sec),
            Self::Text(slot) => TpTimestampRef::Text(intern.resolve(slot)),
        }
    }
}
