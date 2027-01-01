//! Session state, frame compression and payload dispatch.

mod borrowed;
mod decode;
mod encode;
mod entities;
mod json;
mod stream;

use super::bytes::ByteReader;
use super::intern::{InternDecoder, InternEncoder, empty_arc};
use super::lz4::{Lz4StreamDecoder, Lz4StreamEncoder, lz4_compress_block, lz4_decompress_block};
use super::messages::{TpInboundMessage, TpInboundRef};
use super::request_id::ReqIdState;
use super::timestamp::TimestampState;
use super::wire::{
    TP_COMP_DEFLATE_DICT, TP_COMP_DEFLATE_RAW, TP_COMP_LZ4, TP_COMP_MASK, TP_COMP_NONE,
    TP_FLAG_BATCH, TP_FLAG_STATELESS_INTERN, TP_FLAG_STREAM_DICT, TP_FLAG_V3, TP_FLAG_ZSTD,
    TP_LZ4_MAX_BYTES, TP_MAGIC, TP_MAX_FRAME_BYTES, TP_MIN_COMPRESS_BYTES, TP3_LZ4_MAX_BYTES,
    TP3_MIN_COMPRESS_BYTES, TP3_STATIC_DICT, TP3_STREAM_HIST_MIN_BYTES, TP3_STREAM_LZ4_MIN_BYTES,
    TURBOPASEO_PROTOCOL_VERSION, TURBOPASEO_PROTOCOL_VERSION_V1,
};
use super::{TpTimestamp, wire_telemetry_record_uncompressed};
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use std::sync::Arc;

/// Optional Zstd frame decompressor hook registered by desktop hosts (avoids pulling `ruzstd` into mobile).
pub type TpZstdDecoder = fn(&[u8], &mut Vec<u8>, usize) -> Result<(), &'static str>;

pub struct TurbopaseoClientSession {
    version: u8,
    pub(super) rx_intern: InternDecoder,
    tx_intern: InternEncoder,
    rx_ts: TimestampState,
    tx_ts: TimestampState,
    rx_req_id: ReqIdState,
    tx_req_id: ReqIdState,

    // TP3 dense O(1) entity slot tables (lockstep with server agentSlots / wsSlots)
    agent_slots: Vec<Arc<str>>,
    ws_slots: Vec<Arc<str>>,

    // Stream delta state (matches server lastStream*, shared via Arc<str> / TpTimestamp)
    last_stream_agent_id: Arc<str>,
    last_stream_epoch: Arc<str>,
    last_stream_seq: u64,
    last_stream_has_seq: bool,
    last_stream_ts: TpTimestamp,
    last_stream_msg_id: Arc<str>,

    // Lazy zlib engines (only initialized if a deflate frame is ever sent/received)
    inflater: Option<Decompress>,
    deflater: Option<Compress>,
    rx_lz4_stream: Option<Lz4StreamDecoder>,
    tx_lz4_stream: Option<Lz4StreamEncoder>,
    zstd_decoder: Option<TpZstdDecoder>,
    decomp_buf: Vec<u8>,
    tx_buf: Vec<u8>,
    comp_buf: Vec<u8>,
}

impl Default for TurbopaseoClientSession {
    fn default() -> Self {
        Self::new()
    }
}

impl TurbopaseoClientSession {
    pub fn new() -> Self {
        Self::with_version(TURBOPASEO_PROTOCOL_VERSION)
    }

    pub fn with_version(version: u8) -> Self {
        let empty = empty_arc();
        Self {
            version: if version >= TURBOPASEO_PROTOCOL_VERSION {
                TURBOPASEO_PROTOCOL_VERSION
            } else {
                TURBOPASEO_PROTOCOL_VERSION_V1
            },
            rx_intern: InternDecoder::new(),
            tx_intern: InternEncoder::new(),
            rx_ts: TimestampState::default(),
            tx_ts: TimestampState::default(),
            rx_req_id: ReqIdState::default(),
            tx_req_id: ReqIdState::default(),
            agent_slots: Vec::new(),
            ws_slots: Vec::new(),
            last_stream_agent_id: Arc::clone(&empty),
            last_stream_epoch: Arc::clone(&empty),
            last_stream_seq: 0,
            last_stream_has_seq: false,
            last_stream_ts: TpTimestamp::Empty,
            last_stream_msg_id: empty,
            inflater: None,
            deflater: None,
            rx_lz4_stream: None,
            tx_lz4_stream: None,
            zstd_decoder: None,
            decomp_buf: Vec::new(),
            tx_buf: Vec::new(),
            comp_buf: Vec::new(),
        }
    }

    pub fn set_zstd_decoder(&mut self, decoder: TpZstdDecoder) {
        self.zstd_decoder = Some(decoder);
    }

    #[inline(always)]
    pub fn version(&self) -> u8 {
        self.version
    }

    #[inline(always)]
    pub fn is_tp_frame(frame: &[u8]) -> bool {
        frame.len() >= 2 && frame[0] == TP_MAGIC
    }

    /// Decode a TP1/TP3 binary frame into `out`, reusing caller's Vec capacity.
    #[inline]
    pub fn decode_frame(
        &mut self,
        frame: &[u8],
        out: &mut Vec<TpInboundMessage>,
    ) -> Result<(), &'static str> {
        if frame.len() < 3 || frame[0] != TP_MAGIC {
            return Err("invalid TP frame header");
        }
        let flags = frame[1];
        let allowed = if self.version >= 3 { 0x7f } else { 0x07 };
        if (flags & !allowed) != 0 {
            return Err("unknown TP frame flags");
        }
        let comp = flags & TP_COMP_MASK;
        let is_batch = (flags & TP_FLAG_BATCH) != 0;
        let use_dict = (flags & TP_FLAG_STREAM_DICT) != 0;
        let is_stateless = (flags & TP_FLAG_STATELESS_INTERN) != 0;
        let is_zstd = (flags & TP_FLAG_ZSTD) != 0;
        if is_zstd && comp != TP_COMP_DEFLATE_DICT {
            return Err("invalid TP zstd flags");
        }

        let saved_stateless = self.rx_intern.stateless;
        let saved_req = if is_stateless {
            self.rx_intern.stateless = true;
            Some(std::mem::take(&mut self.rx_req_id))
        } else {
            None
        };
        let saved_ts = if is_stateless {
            Some(std::mem::take(&mut self.rx_ts))
        } else {
            None
        };
        let res = match comp {
            TP_COMP_NONE => {
                if use_dict {
                    self.rx_lz4_stream
                        .get_or_insert_with(Lz4StreamDecoder::new)
                        .append_history(&frame[2..]);
                }
                let mut r = ByteReader::new(&frame[2..]);
                self.decode_payload(&mut r, is_batch, out)
            }
            TP_COMP_LZ4 => {
                let mut hdr = ByteReader::new(&frame[2..]);
                let raw_len = hdr.varuint()? as usize;
                if raw_len > TP_MAX_FRAME_BYTES {
                    return Err("TP decompressed frame exceeds limit");
                }
                let compressed = &frame[2 + hdr.pos..];
                let mut buf = std::mem::take(&mut self.decomp_buf);
                let decomp_res = if use_dict {
                    self.rx_lz4_stream
                        .get_or_insert_with(Lz4StreamDecoder::new)
                        .decompress_and_advance(compressed, &mut buf, raw_len)
                } else {
                    lz4_decompress_block(compressed, &mut buf, raw_len)
                };
                let result = decomp_res.and_then(|()| {
                    let mut r = ByteReader::new(&buf[..raw_len]);
                    self.decode_payload(&mut r, is_batch, out)
                });
                self.decomp_buf = buf;
                result
            }
            TP_COMP_DEFLATE_RAW | TP_COMP_DEFLATE_DICT => {
                let mut hdr = ByteReader::new(&frame[2..]);
                let raw_len = hdr.varuint()? as usize;
                if raw_len > TP_MAX_FRAME_BYTES {
                    return Err("TP decompressed frame exceeds limit");
                }
                let compressed = &frame[2 + hdr.pos..];
                if is_zstd {
                    let Some(decode_zstd) = self.zstd_decoder else {
                        return Err("TP zstd decoder unavailable");
                    };
                    decode_zstd(compressed, &mut self.decomp_buf, raw_len)?;
                } else if comp == TP_COMP_DEFLATE_DICT {
                    self.inflate_raw_dict(compressed, raw_len)?;
                } else {
                    self.inflate_raw(compressed, raw_len)?;
                }
                wire_telemetry_record_uncompressed(raw_len);
                let buf = std::mem::take(&mut self.decomp_buf);
                let result = {
                    let mut r = ByteReader::new(&buf[..raw_len]);
                    self.decode_payload(&mut r, is_batch, out)
                };
                self.decomp_buf = buf;
                result
            }
            _ => Err("unsupported TP compression"),
        };
        if let Some(prev) = saved_req {
            self.rx_req_id = prev;
        }
        if let Some(prev) = saved_ts {
            self.rx_ts = prev;
        }
        self.rx_intern.stateless = saved_stateless;
        res
    }

    fn inflate_raw(&mut self, input: &[u8], expected_len: usize) -> Result<(), &'static str> {
        let inflater = self.inflater.get_or_insert_with(|| Decompress::new(false));
        inflater.reset(false);
        self.decomp_buf.clear();
        self.decomp_buf.reserve(expected_len);
        // SAFETY: `decompress_vec` writes into spare capacity and updates `len`.
        let status = inflater
            .decompress_vec(input, &mut self.decomp_buf, FlushDecompress::Finish)
            .map_err(|_| "TP1 raw inflate failed")?;
        if status != Status::StreamEnd || self.decomp_buf.len() != expected_len {
            return Err("TP1 raw inflate size mismatch");
        }
        Ok(())
    }

    fn inflate_raw_dict(&mut self, input: &[u8], expected_len: usize) -> Result<(), &'static str> {
        let inflater = self.inflater.get_or_insert_with(|| Decompress::new(false));
        inflater.reset(false);
        inflater
            .set_dictionary(TP3_STATIC_DICT)
            .map_err(|_| "TP3 dict inflate set_dictionary failed")?;
        self.decomp_buf.clear();
        self.decomp_buf.reserve(expected_len);
        let status = inflater
            .decompress_vec(input, &mut self.decomp_buf, FlushDecompress::Finish)
            .map_err(|_| "TP3 dict inflate failed")?;
        if status != Status::StreamEnd || self.decomp_buf.len() != expected_len {
            return Err("TP3 dict inflate size mismatch");
        }
        Ok(())
    }

    #[inline]
    fn decode_payload(
        &mut self,
        r: &mut ByteReader<'_>,
        is_batch: bool,
        out: &mut Vec<TpInboundMessage>,
    ) -> Result<(), &'static str> {
        self.rx_intern.compact_arena();
        if is_batch {
            let count = r.varuint()? as usize;
            if count > 4096 {
                return Err("TP1 batch too large");
            }
            out.reserve(count);
            for _ in 0..count {
                out.push(self.read_s2c_message(r)?);
            }
        } else {
            out.push(self.read_s2c_message(r)?);
        }
        if r.remaining() != 0 {
            return Err("trailing bytes in TP1 frame");
        }
        Ok(())
    }

    /// Zero-allocation streaming visitor decode for TP1/TP3 frames.
    /// Hot messages (`Pong`, `AgentStreamText`, `AgentFastDelta`, `WorkspaceFastDelta`,
    /// `TerminalOutput`, `RawBinary`) are passed with borrowed `&str`/`&[u8]` slices directly
    /// from the frame buffer / intern arena / slot table.
    #[inline]
    pub fn decode_frame_ref(
        &mut self,
        frame: &[u8],
        mut on_msg: impl FnMut(TpInboundRef<'_>),
    ) -> Result<(), &'static str> {
        if frame.len() < 3 || frame[0] != TP_MAGIC {
            return Err("invalid TP frame header");
        }
        let flags = frame[1];
        let allowed = if self.version >= 3 { 0x7f } else { 0x07 };
        if (flags & !allowed) != 0 {
            return Err("unknown TP frame flags");
        }
        let comp = flags & TP_COMP_MASK;
        let is_batch = (flags & TP_FLAG_BATCH) != 0;
        let use_dict = (flags & TP_FLAG_STREAM_DICT) != 0;
        let is_stateless = (flags & TP_FLAG_STATELESS_INTERN) != 0;
        let is_zstd = (flags & TP_FLAG_ZSTD) != 0;
        if is_zstd && comp != TP_COMP_DEFLATE_DICT {
            return Err("invalid TP zstd flags");
        }

        let saved_stateless = self.rx_intern.stateless;
        let saved_req = if is_stateless {
            self.rx_intern.stateless = true;
            Some(std::mem::take(&mut self.rx_req_id))
        } else {
            None
        };
        let saved_ts = if is_stateless {
            Some(std::mem::take(&mut self.rx_ts))
        } else {
            None
        };
        let res = match comp {
            TP_COMP_NONE => {
                wire_telemetry_record_uncompressed(frame.len().saturating_sub(2));
                if use_dict {
                    self.rx_lz4_stream
                        .get_or_insert_with(Lz4StreamDecoder::new)
                        .append_history(&frame[2..]);
                }
                let mut r = ByteReader::new(&frame[2..]);
                self.decode_payload_ref(&mut r, is_batch, &mut on_msg)
            }
            TP_COMP_LZ4 => {
                let mut hdr = ByteReader::new(&frame[2..]);
                let raw_len = hdr.varuint()? as usize;
                if raw_len > TP_MAX_FRAME_BYTES {
                    return Err("TP decompressed frame exceeds limit");
                }
                let compressed = &frame[2 + hdr.pos..];
                let mut buf = std::mem::take(&mut self.decomp_buf);
                let decomp_res = if use_dict {
                    self.rx_lz4_stream
                        .get_or_insert_with(Lz4StreamDecoder::new)
                        .decompress_and_advance(compressed, &mut buf, raw_len)
                } else {
                    lz4_decompress_block(compressed, &mut buf, raw_len)
                };
                let result = decomp_res.and_then(|()| {
                    wire_telemetry_record_uncompressed(raw_len);
                    let mut r = ByteReader::new(&buf[..raw_len]);
                    self.decode_payload_ref(&mut r, is_batch, &mut on_msg)
                });
                self.decomp_buf = buf;
                result
            }
            TP_COMP_DEFLATE_RAW | TP_COMP_DEFLATE_DICT => {
                let mut hdr = ByteReader::new(&frame[2..]);
                let raw_len = hdr.varuint()? as usize;
                if raw_len > TP_MAX_FRAME_BYTES {
                    return Err("TP decompressed frame exceeds limit");
                }
                let compressed = &frame[2 + hdr.pos..];
                if is_zstd {
                    let Some(decode_zstd) = self.zstd_decoder else {
                        return Err("TP zstd decoder unavailable");
                    };
                    decode_zstd(compressed, &mut self.decomp_buf, raw_len)?;
                } else if comp == TP_COMP_DEFLATE_DICT {
                    self.inflate_raw_dict(compressed, raw_len)?;
                } else {
                    self.inflate_raw(compressed, raw_len)?;
                }
                wire_telemetry_record_uncompressed(raw_len);
                let buf = std::mem::take(&mut self.decomp_buf);
                let result = {
                    let mut r = ByteReader::new(&buf[..raw_len]);
                    self.decode_payload_ref(&mut r, is_batch, &mut on_msg)
                };
                self.decomp_buf = buf;
                result
            }
            _ => Err("unsupported TP compression"),
        };
        if let Some(prev) = saved_req {
            self.rx_req_id = prev;
        }
        if let Some(prev) = saved_ts {
            self.rx_ts = prev;
        }
        self.rx_intern.stateless = saved_stateless;
        res
    }

    #[inline]
    fn decode_payload_ref(
        &mut self,
        r: &mut ByteReader<'_>,
        is_batch: bool,
        on_msg: &mut impl FnMut(TpInboundRef<'_>),
    ) -> Result<(), &'static str> {
        self.rx_intern.compact_arena();
        if is_batch {
            let count = r.varuint()? as usize;
            if count > 4096 {
                return Err("TP1 batch too large");
            }
            for _ in 0..count {
                self.read_s2c_message_ref(r, on_msg)?;
            }
        } else {
            self.read_s2c_message_ref(r, on_msg)?;
        }
        if r.remaining() != 0 {
            return Err("trailing bytes in TP1 frame");
        }
        Ok(())
    }

    fn finalize_tx_ref(&mut self, is_batch: bool) -> &[u8] {
        let raw_len = self.tx_buf.len() - 2;
        let v3_bit = if self.version >= 3 { TP_FLAG_V3 } else { 0 };
        let batch_bit = if is_batch { TP_FLAG_BATCH } else { 0 };
        let max_lz4 = if self.version >= 3 { TP3_LZ4_MAX_BYTES } else { TP_LZ4_MAX_BYTES };

        // TP3 rolling 64 KiB stream-dictionary LZ4 path (pre-seeded with TP3_STATIC_DICT)
        if self.version >= 3 && raw_len <= max_lz4 {
            if raw_len >= TP3_STREAM_LZ4_MIN_BYTES {
                let enc = self.tx_lz4_stream.get_or_insert_with(Lz4StreamEncoder::new);
                enc.compress_and_advance(&self.tx_buf[2..], &mut self.comp_buf);
                let mut hdr = [0u8; 8];
                let mut hlen = 2usize;
                hdr[0] = TP_MAGIC;
                hdr[1] = TP_COMP_LZ4 | batch_bit | TP_FLAG_V3 | TP_FLAG_STREAM_DICT;
                let mut n = raw_len as u64;
                while n >= 0x80 {
                    hdr[hlen] = ((n & 0x7f) as u8) | 0x80;
                    hlen += 1;
                    n >>= 7;
                }
                hdr[hlen] = n as u8;
                hlen += 1;
                if hlen + self.comp_buf.len() < self.tx_buf.len() {
                    self.tx_buf.clear();
                    self.tx_buf.extend_from_slice(&hdr[..hlen]);
                    self.tx_buf.extend_from_slice(&self.comp_buf);
                    return &self.tx_buf;
                }
                self.tx_buf[1] = TP_COMP_NONE | batch_bit | TP_FLAG_V3 | TP_FLAG_STREAM_DICT;
                return &self.tx_buf;
            }
            if raw_len >= TP3_STREAM_HIST_MIN_BYTES {
                self.tx_lz4_stream
                    .get_or_insert_with(Lz4StreamEncoder::new)
                    .record_uncompressed(&self.tx_buf[2..]);
                self.tx_buf[1] = TP_COMP_NONE | batch_bit | TP_FLAG_V3 | TP_FLAG_STREAM_DICT;
                return &self.tx_buf;
            }
        }

        let min_comp = if self.version >= 3 { TP3_MIN_COMPRESS_BYTES } else { TP_MIN_COMPRESS_BYTES };
        if raw_len >= min_comp {
            if raw_len <= max_lz4 {
                lz4_compress_block(&self.tx_buf[2..], &mut self.comp_buf);
                let mut hdr = [0u8; 8];
                let mut hlen = 2usize;
                hdr[0] = TP_MAGIC;
                hdr[1] = TP_COMP_LZ4 | batch_bit | v3_bit;
                let mut n = raw_len as u64;
                while n >= 0x80 {
                    hdr[hlen] = ((n & 0x7f) as u8) | 0x80;
                    hlen += 1;
                    n >>= 7;
                }
                hdr[hlen] = n as u8;
                hlen += 1;
                if hlen + self.comp_buf.len() < self.tx_buf.len() {
                    self.tx_buf.clear();
                    self.tx_buf.extend_from_slice(&hdr[..hlen]);
                    self.tx_buf.extend_from_slice(&self.comp_buf);
                    return &self.tx_buf;
                }
            } else {
                let deflater = self
                    .deflater
                    .get_or_insert_with(|| Compress::new(Compression::fast(), false));
                deflater.reset();
                self.comp_buf.clear();
                self.comp_buf.reserve(raw_len + 64);
                if let Ok(Status::StreamEnd) = deflater.compress_vec(
                    &self.tx_buf[2..],
                    &mut self.comp_buf,
                    FlushCompress::Finish,
                ) {
                    let mut hdr = [0u8; 8];
                    let mut hlen = 2usize;
                    hdr[0] = TP_MAGIC;
                    hdr[1] = TP_COMP_DEFLATE_RAW | batch_bit | v3_bit;
                    let mut n = raw_len as u64;
                    while n >= 0x80 {
                        hdr[hlen] = ((n & 0x7f) as u8) | 0x80;
                        hlen += 1;
                        n >>= 7;
                    }
                    hdr[hlen] = n as u8;
                    hlen += 1;
                    if hlen + self.comp_buf.len() < self.tx_buf.len() {
                        self.tx_buf.clear();
                        self.tx_buf.extend_from_slice(&hdr[..hlen]);
                        self.tx_buf.extend_from_slice(&self.comp_buf);
                        return &self.tx_buf;
                    }
                }
            }
        }
        &self.tx_buf
    }

    fn finalize_tx(&mut self, is_batch: bool) -> Vec<u8> {
        self.finalize_tx_ref(is_batch).to_vec()
    }

    fn begin_single(&mut self) {
        self.tx_buf.clear();
        self.tx_buf.push(TP_MAGIC);
        self.tx_buf.push(TP_COMP_NONE | if self.version >= 3 { TP_FLAG_V3 } else { 0 });
    }
}
