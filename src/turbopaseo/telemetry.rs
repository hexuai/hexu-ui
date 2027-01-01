use super::wire::TURBOPASEO_PROTOCOL_VERSION_V1;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

/// Active wire transport identifier reported to the telemetry HUD.
pub const TP_TRANSPORT_WS: u8 = 0;
pub const TP_TRANSPORT_UNIX: u8 = 1;
pub const TP_TRANSPORT_SHM: u8 = 2;
pub const TP_TRANSPORT_WT: u8 = 3;

/// Lock-free live wire telemetry sampled by the performance HUD.
#[derive(Clone, Copy, Debug, Default)]
pub struct WireTelemetrySnapshot {
    pub tp1_active: bool,
    pub protocol_version: u8,
    pub transport_kind: u8,
    pub rx_wire_bytes: u64,
    pub rx_uncompressed_bytes: u64,
    pub tx_wire_bytes: u64,
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub rx_messages: u64,
    pub rx_decode_ns: u64,
}

static TELEM_TP1: AtomicBool = AtomicBool::new(false);
static TELEM_VERSION: AtomicU8 = AtomicU8::new(0);
static TELEM_TRANSPORT: AtomicU8 = AtomicU8::new(TP_TRANSPORT_WS);
static TELEM_RX_BYTES: AtomicU64 = AtomicU64::new(0);
static TELEM_RX_UNCOMP_BYTES: AtomicU64 = AtomicU64::new(0);
static TELEM_TX_BYTES: AtomicU64 = AtomicU64::new(0);
static TELEM_RX_FRAMES: AtomicU64 = AtomicU64::new(0);
static TELEM_TX_FRAMES: AtomicU64 = AtomicU64::new(0);
static TELEM_RX_MSGS: AtomicU64 = AtomicU64::new(0);
static TELEM_RX_DECODE_NS: AtomicU64 = AtomicU64::new(0);

pub fn wire_telemetry_reset() {
    TELEM_TP1.store(false, Ordering::Relaxed);
    TELEM_VERSION.store(0, Ordering::Relaxed);
    TELEM_TRANSPORT.store(TP_TRANSPORT_WS, Ordering::Relaxed);
    TELEM_RX_BYTES.store(0, Ordering::Relaxed);
    TELEM_RX_UNCOMP_BYTES.store(0, Ordering::Relaxed);
    TELEM_TX_BYTES.store(0, Ordering::Relaxed);
    TELEM_RX_FRAMES.store(0, Ordering::Relaxed);
    TELEM_TX_FRAMES.store(0, Ordering::Relaxed);
    TELEM_RX_MSGS.store(0, Ordering::Relaxed);
    TELEM_RX_DECODE_NS.store(0, Ordering::Relaxed);
}

pub fn wire_telemetry_set_transport(kind: u8) {
    TELEM_TRANSPORT.store(kind, Ordering::Relaxed);
}

#[inline]
pub fn wire_telemetry_record_uncompressed(bytes: usize) {
    TELEM_RX_UNCOMP_BYTES.fetch_add(bytes as u64, Ordering::Relaxed);
}

pub fn wire_telemetry_set_tp1(active: bool) {
    TELEM_TP1.store(active, Ordering::Relaxed);
    if active && TELEM_VERSION.load(Ordering::Relaxed) == 0 {
        TELEM_VERSION.store(TURBOPASEO_PROTOCOL_VERSION_V1, Ordering::Relaxed);
    } else if !active {
        TELEM_VERSION.store(0, Ordering::Relaxed);
    }
}

pub fn wire_telemetry_set_version(version: u8) {
    TELEM_VERSION.store(version, Ordering::Relaxed);
    TELEM_TP1.store(version > 0, Ordering::Relaxed);
}

#[inline]
pub fn wire_telemetry_record_tx(bytes: usize) {
    TELEM_TX_BYTES.fetch_add(bytes as u64, Ordering::Relaxed);
    TELEM_TX_FRAMES.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub fn wire_telemetry_record_rx(bytes: usize) {
    TELEM_RX_BYTES.fetch_add(bytes as u64, Ordering::Relaxed);
    TELEM_RX_FRAMES.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub fn wire_telemetry_record_decode(messages: usize, elapsed_ns: u64) {
    TELEM_RX_MSGS.fetch_add(messages as u64, Ordering::Relaxed);
    TELEM_RX_DECODE_NS.fetch_add(elapsed_ns, Ordering::Relaxed);
}

pub fn wire_telemetry_snapshot() -> WireTelemetrySnapshot {
    let protocol_version = TELEM_VERSION.load(Ordering::Relaxed);
    WireTelemetrySnapshot {
        tp1_active: TELEM_TP1.load(Ordering::Relaxed) || protocol_version > 0,
        protocol_version,
        transport_kind: TELEM_TRANSPORT.load(Ordering::Relaxed),
        rx_wire_bytes: TELEM_RX_BYTES.load(Ordering::Relaxed),
        rx_uncompressed_bytes: TELEM_RX_UNCOMP_BYTES.load(Ordering::Relaxed),
        tx_wire_bytes: TELEM_TX_BYTES.load(Ordering::Relaxed),
        rx_frames: TELEM_RX_FRAMES.load(Ordering::Relaxed),
        tx_frames: TELEM_TX_FRAMES.load(Ordering::Relaxed),
        rx_messages: TELEM_RX_MSGS.load(Ordering::Relaxed),
        rx_decode_ns: TELEM_RX_DECODE_NS.load(Ordering::Relaxed),
    }
}
