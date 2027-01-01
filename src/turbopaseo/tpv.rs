//! TurboPaseo packed values (TPV).

use super::bytes::{ByteReader, write_raw_str, write_varuint};
use super::intern::{InternDecoder, InternEncoder};
use serde_json::{Map, Number, Value};

const TPV_NULL: u8 = 0x00;
const TPV_FALSE: u8 = 0x01;
const TPV_TRUE: u8 = 0x02;
const TPV_POS_INT: u8 = 0x03;
const TPV_NEG_INT: u8 = 0x04;
const TPV_F64: u8 = 0x05;
const TPV_RAW_STR: u8 = 0x06;
const TPV_INTERN_STR: u8 = 0x07;
const TPV_ARRAY: u8 = 0x08;
const TPV_OBJECT: u8 = 0x09;
const TPV_BYTES: u8 = 0x0a;
const TPV_SMALL_INT_BASE: u8 = 0x10;
const TPV_SHORT_ARR_BASE: u8 = 0x30;
const TPV_SHORT_OBJ_BASE: u8 = 0x40;

pub(super) fn write_tpv(out: &mut Vec<u8>, intern: &mut InternEncoder, value: &Value) {
    match value {
        Value::Null => out.push(TPV_NULL),
        Value::Bool(false) => out.push(TPV_FALSE),
        Value::Bool(true) => out.push(TPV_TRUE),
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                if u <= 31 {
                    out.push(TPV_SMALL_INT_BASE + u as u8);
                } else {
                    out.push(TPV_POS_INT);
                    write_varuint(out, u);
                }
            } else if let Some(i) = n.as_i64() {
                if (0..=31).contains(&i) {
                    out.push(TPV_SMALL_INT_BASE + i as u8);
                } else if i >= 0 {
                    out.push(TPV_POS_INT);
                    write_varuint(out, i as u64);
                } else {
                    out.push(TPV_NEG_INT);
                    write_varuint(out, (-1i128 - i as i128) as u64);
                }
            } else if let Some(f) = n.as_f64() {
                out.push(TPV_F64);
                out.extend_from_slice(&f.to_le_bytes());
            } else {
                out.push(TPV_NULL);
            }
        }
        Value::String(s) => {
            if s.len() <= 128 {
                out.push(TPV_INTERN_STR);
                intern.write(out, s);
            } else {
                out.push(TPV_RAW_STR);
                write_raw_str(out, s);
            }
        }
        Value::Array(arr) => {
            if arr.len() < 16 {
                out.push(TPV_SHORT_ARR_BASE + arr.len() as u8);
            } else {
                out.push(TPV_ARRAY);
                write_varuint(out, arr.len() as u64);
            }
            for v in arr {
                write_tpv(out, intern, v);
            }
        }
        Value::Object(map) => {
            if map.len() < 16 {
                out.push(TPV_SHORT_OBJ_BASE + map.len() as u8);
            } else {
                out.push(TPV_OBJECT);
                write_varuint(out, map.len() as u64);
            }
            for (k, v) in map {
                intern.write(out, k);
                write_tpv(out, intern, v);
            }
        }
    }
}

pub(super) fn read_tpv(
    r: &mut ByteReader<'_>,
    intern: &mut InternDecoder,
    depth: u8,
) -> Result<Value, &'static str> {
    if depth > 64 {
        return Err("tpv nesting too deep");
    }
    let tag = r.u8()?;
    if (TPV_SMALL_INT_BASE..=TPV_SMALL_INT_BASE + 31).contains(&tag) {
        return Ok(Value::Number(Number::from((tag - TPV_SMALL_INT_BASE) as u64)));
    }
    if (TPV_SHORT_ARR_BASE..=TPV_SHORT_ARR_BASE + 15).contains(&tag) {
        let len = (tag - TPV_SHORT_ARR_BASE) as usize;
        let mut arr = Vec::with_capacity(len);
        for _ in 0..len {
            arr.push(read_tpv(r, intern, depth + 1)?);
        }
        return Ok(Value::Array(arr));
    }
    if (TPV_SHORT_OBJ_BASE..=TPV_SHORT_OBJ_BASE + 15).contains(&tag) {
        let len = (tag - TPV_SHORT_OBJ_BASE) as usize;
        let mut map = Map::with_capacity(len);
        for _ in 0..len {
            let k = intern.read_str(r)?;
            let v = read_tpv(r, intern, depth + 1)?;
            map.insert(k, v);
        }
        return Ok(Value::Object(map));
    }
    match tag {
        TPV_NULL => Ok(Value::Null),
        TPV_FALSE => Ok(Value::Bool(false)),
        TPV_TRUE => Ok(Value::Bool(true)),
        TPV_POS_INT => Ok(Value::Number(Number::from(r.varuint()?))),
        TPV_NEG_INT => {
            let v = r.varuint()?;
            let signed = -1i64.checked_sub(v as i64).ok_or("neg int overflow")?;
            Ok(Value::Number(Number::from(signed)))
        }
        TPV_F64 => {
            let f = r.f64()?;
            Ok(Number::from_f64(f).map_or(Value::Null, Value::Number))
        }
        TPV_RAW_STR => Ok(Value::String(r.raw_str()?)),
        TPV_INTERN_STR => Ok(Value::String(intern.read_str(r)?)),
        TPV_ARRAY => {
            let len = r.varuint()? as usize;
            if len > 1_000_000 {
                return Err("tpv array too large");
            }
            let mut arr = Vec::with_capacity(len.min(4096));
            for _ in 0..len {
                arr.push(read_tpv(r, intern, depth + 1)?);
            }
            Ok(Value::Array(arr))
        }
        TPV_OBJECT => {
            let len = r.varuint()? as usize;
            if len > 1_000_000 {
                return Err("tpv object too large");
            }
            let mut map = Map::with_capacity(len.min(4096));
            for _ in 0..len {
                let k = intern.read_str(r)?;
                let v = read_tpv(r, intern, depth + 1)?;
                map.insert(k, v);
            }
            Ok(Value::Object(map))
        }
        TPV_BYTES => {
            let len = r.varuint()? as usize;
            let bytes = r.slice(len)?;
            Ok(Value::Array(bytes.iter().map(|&b| Value::from(b)).collect()))
        }
        _ => Err("invalid tpv tag"),
    }
}
