use crate::{
    connection::Connection,
    relay,
    turbopaseo::{
        TP_TRANSPORT_SHM, TP_TRANSPORT_UNIX, TP_TRANSPORT_WS, TpC2sOp, TpInboundMessage,
        TpInboundRef, TurbopaseoClientSession, wire_telemetry_record_decode,
        wire_telemetry_record_rx, wire_telemetry_record_tx, wire_telemetry_reset,
        wire_telemetry_set_transport, wire_telemetry_set_version,
    },
};
use futures_util::{SinkExt, StreamExt};
use crate::time::Instant;
use tokio_tungstenite::tungstenite::{Error, Message, protocol::WebSocketConfig};

const TP3_UNIX_FRAME_TEXT: u8 = 0x01;
const TP3_UNIX_FRAME_BINARY: u8 = 0x02;
const TP3_UNIX_FRAME_RAW_BIN: u8 = 0x03;
const TP3_UNIX_FRAME_CLOSE: u8 = 0x04;
const TP3_UNIX_MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

// Lock-free SPSC shared-memory ring layout (byte-identical to Tp3ShmRing in turbopaseo-node.ts)
#[cfg(unix)]
pub const TP3_SHM_MAGIC: u32 = 0x5450_3353; // "TP3S"
#[cfg(unix)]
pub const TP3_SHM_VERSION: u32 = 1;
#[cfg(unix)]
pub const TP3_SHM_HEADER_BYTES: usize = 128;
#[cfg(unix)]
pub const TP3_SHM_RING_BYTES: usize = 1024 * 1024; // 1 MiB power-of-2 ring per direction
#[cfg(unix)]
pub const TP3_SHM_TOTAL_BYTES: usize = TP3_SHM_HEADER_BYTES + 2 * TP3_SHM_RING_BYTES;

#[cfg(unix)]
struct ShmRegion {
    ptr: *mut u8,
    len: usize,
}

#[cfg(unix)]
unsafe impl Send for ShmRegion {}
#[cfg(unix)]
unsafe impl Sync for ShmRegion {}

#[cfg(unix)]
impl Drop for ShmRegion {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                libc::munmap(self.ptr as *mut libc::c_void, self.len);
            }
        }
    }
}

#[cfg(unix)]
impl ShmRegion {
    fn open_or_create(path: &str, create: bool) -> Result<Self, String> {
        use std::os::unix::io::AsRawFd;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(path)
            .map_err(|e| format!("SHM open failed ({path}): {e}"))?;
        if create {
            file.set_len(TP3_SHM_TOTAL_BYTES as u64)
                .map_err(|e| format!("SHM resize failed: {e}"))?;
        }
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                TP3_SHM_TOTAL_BYTES,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(format!("SHM mmap failed ({path})"));
        }
        let region = Self {
            ptr: ptr as *mut u8,
            len: TP3_SHM_TOTAL_BYTES,
        };
        if create {
            unsafe {
                std::ptr::write_bytes(region.ptr, 0, TP3_SHM_HEADER_BYTES);
                *(region.ptr as *mut u32) = TP3_SHM_MAGIC;
                *(region.ptr.add(4) as *mut u32) = TP3_SHM_VERSION;
                *(region.ptr.add(8) as *mut u32) = TP3_SHM_RING_BYTES as u32;
            }
        } else {
            let magic = unsafe { *(region.ptr as *const u32) };
            let ver = unsafe { *(region.ptr.add(4) as *const u32) };
            let ring_sz = unsafe { *(region.ptr.add(8) as *const u32) } as usize;
            if magic != TP3_SHM_MAGIC || ver != TP3_SHM_VERSION || ring_sz != TP3_SHM_RING_BYTES {
                return Err("Invalid TP3 SHM header".into());
            }
        }
        Ok(region)
    }

    fn from_raw_fd(fd: std::os::unix::io::RawFd) -> Result<Self, String> {
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                TP3_SHM_TOTAL_BYTES,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        unsafe { libc::close(fd) };
        if ptr == libc::MAP_FAILED {
            return Err("SHM mmap on received fd failed".into());
        }
        let region = Self {
            ptr: ptr as *mut u8,
            len: TP3_SHM_TOTAL_BYTES,
        };
        let magic = unsafe { *(region.ptr as *const u32) };
        let ver = unsafe { *(region.ptr.add(4) as *const u32) };
        let ring_sz = unsafe { *(region.ptr.add(8) as *const u32) } as usize;
        if magic != TP3_SHM_MAGIC || ver != TP3_SHM_VERSION || ring_sz != TP3_SHM_RING_BYTES {
            return Err("Invalid TP3 memfd SHM header".into());
        }
        Ok(region)
    }

    #[inline(always)]
    fn atomic_u32(&self, byte_offset: usize) -> &std::sync::atomic::AtomicU32 {
        unsafe { &*(self.ptr.add(byte_offset) as *const std::sync::atomic::AtomicU32) }
    }

    #[inline(always)]
    fn s2c_data(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.add(TP3_SHM_HEADER_BYTES), TP3_SHM_RING_BYTES) }
    }

    #[inline(always)]
    fn c2s_write(&mut self, kind: u8, payload: &[u8]) -> bool {
        // SAFETY: the mapping holds the whole ring, and `&mut self` rules out other slices of this region.
        let ring = unsafe {
            std::slice::from_raw_parts_mut(
                self.ptr.add(TP3_SHM_HEADER_BYTES + TP3_SHM_RING_BYTES),
                TP3_SHM_RING_BYTES,
            )
        };
        shm_ring_write(ring, self.atomic_u32(64), self.atomic_u32(68), kind, payload)
    }

    #[cfg(test)]
    #[inline(always)]
    fn s2c_write(&mut self, kind: u8, payload: &[u8]) -> bool {
        // SAFETY: as in `c2s_write`.
        let ring = unsafe {
            std::slice::from_raw_parts_mut(self.ptr.add(TP3_SHM_HEADER_BYTES), TP3_SHM_RING_BYTES)
        };
        shm_ring_write(ring, self.atomic_u32(12), self.atomic_u32(16), kind, payload)
    }

    #[cfg(test)]
    #[inline(always)]
    fn c2s_data(&self) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(
                self.ptr.add(TP3_SHM_HEADER_BYTES + TP3_SHM_RING_BYTES),
                TP3_SHM_RING_BYTES,
            )
        }
    }
}

#[cfg(unix)]
fn shm_ring_write(
    ring: &mut [u8],
    head_atom: &std::sync::atomic::AtomicU32,
    tail_atom: &std::sync::atomic::AtomicU32,
    kind: u8,
    payload: &[u8],
) -> bool {
    use std::sync::atomic::Ordering;
    let total = 5 + payload.len();
    if total >= TP3_SHM_RING_BYTES {
        return false;
    }
    let head = head_atom.load(Ordering::Relaxed);
    let tail = tail_atom.load(Ordering::Acquire);
    let used = head.wrapping_sub(tail) as usize;
    if TP3_SHM_RING_BYTES - used <= total {
        return false;
    }
    let mask = TP3_SHM_RING_BYTES - 1;
    let mut hdr = [0u8; 5];
    hdr[0] = kind;
    hdr[1..5].copy_from_slice(&(payload.len() as u32).to_le_bytes());

    let mut pos = (head as usize) & mask;
    let first = (TP3_SHM_RING_BYTES - pos).min(5);
    ring[pos..pos + first].copy_from_slice(&hdr[..first]);
    if first < 5 {
        ring[..5 - first].copy_from_slice(&hdr[first..]);
    }
    pos = (pos + 5) & mask;

    let p_first = (TP3_SHM_RING_BYTES - pos).min(payload.len());
    ring[pos..pos + p_first].copy_from_slice(&payload[..p_first]);
    if p_first < payload.len() {
        ring[..payload.len() - p_first].copy_from_slice(&payload[p_first..]);
    }
    head_atom.store(head.wrapping_add(total as u32), Ordering::Release);
    true
}

#[cfg(unix)]
fn shm_ring_peek_kind(
    ring: &[u8],
    head_atom: &std::sync::atomic::AtomicU32,
    tail_atom: &std::sync::atomic::AtomicU32,
) -> Option<u8> {
    use std::sync::atomic::Ordering;
    let tail = tail_atom.load(Ordering::Relaxed);
    let head = head_atom.load(Ordering::Acquire);
    let avail = head.wrapping_sub(tail) as usize;
    if avail < 5 {
        return None;
    }
    let mask = TP3_SHM_RING_BYTES - 1;
    let pos = (tail as usize) & mask;
    let mut hdr = [0u8; 5];
    let first = (TP3_SHM_RING_BYTES - pos).min(5);
    hdr[..first].copy_from_slice(&ring[pos..pos + first]);
    if first < 5 {
        hdr[first..].copy_from_slice(&ring[..5 - first]);
    }
    let len = u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
    if len >= TP3_SHM_RING_BYTES || avail < 5 + len {
        return None;
    }
    Some(hdr[0])
}

#[cfg(unix)]
fn shm_ring_read_into(
    ring: &[u8],
    head_atom: &std::sync::atomic::AtomicU32,
    tail_atom: &std::sync::atomic::AtomicU32,
    dst: &mut Vec<u8>,
) -> Option<Result<u8, &'static str>> {
    use std::sync::atomic::Ordering;
    let tail = tail_atom.load(Ordering::Relaxed);
    let head = head_atom.load(Ordering::Acquire);
    let avail = head.wrapping_sub(tail) as usize;
    if avail < 5 {
        return None;
    }
    let mask = TP3_SHM_RING_BYTES - 1;
    let mut hdr = [0u8; 5];
    let pos = (tail as usize) & mask;
    let first = (TP3_SHM_RING_BYTES - pos).min(5);
    hdr[..first].copy_from_slice(&ring[pos..pos + first]);
    if first < 5 {
        hdr[first..].copy_from_slice(&ring[..5 - first]);
    }
    let kind = hdr[0];
    let len = u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
    if len >= TP3_SHM_RING_BYTES {
        return Some(Err("SHM frame exceeds ring capacity"));
    }
    if avail < 5 + len {
        return None;
    }
    let p_pos = (pos + 5) & mask;
    dst.clear();
    dst.resize(len, 0);
    let p_first = (TP3_SHM_RING_BYTES - p_pos).min(len);
    dst[..p_first].copy_from_slice(&ring[p_pos..p_pos + p_first]);
    if p_first < len {
        dst[p_first..].copy_from_slice(&ring[..len - p_first]);
    }
    tail_atom.store(tail.wrapping_add((5 + len) as u32), Ordering::Release);
    Some(Ok(kind))
}

#[cfg(all(unix, test))]
fn shm_ring_read(
    ring: &[u8],
    head_atom: &std::sync::atomic::AtomicU32,
    tail_atom: &std::sync::atomic::AtomicU32,
) -> Option<Result<(u8, Vec<u8>), &'static str>> {
    let mut payload = Vec::new();
    match shm_ring_read_into(ring, head_atom, tail_atom, &mut payload) {
        Some(Ok(kind)) => Some(Ok((kind, payload))),
        Some(Err(e)) => Some(Err(e)),
        None => None,
    }
}

#[cfg(target_os = "linux")]
#[cfg_attr(not(test), allow(dead_code))]
struct IoUringPoll {
    ring_fd: i32,
    sq_ptr: *mut u8,
    sq_sz: usize,
    cq_ptr: *mut u8,
    cq_sz: usize,
    sqes: *mut [u8; 64],
    sqes_sz: usize,
    sq_tail_off: usize,
    sq_mask: u32,
    sq_array_off: usize,
    cq_head_off: usize,
    cq_tail_off: usize,
    cq_mask: u32,
    cqes_off: usize,
    rx_armed: bool,
    stop_armed: bool,
    use_multishot: bool,
}

#[cfg(target_os = "linux")]
unsafe impl Send for IoUringPoll {}

#[cfg(target_os = "linux")]
impl Drop for IoUringPoll {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.sqes as *mut libc::c_void, self.sqes_sz);
            if self.cq_ptr != self.sq_ptr {
                libc::munmap(self.cq_ptr as *mut libc::c_void, self.cq_sz);
            }
            libc::munmap(self.sq_ptr as *mut libc::c_void, self.sq_sz);
            libc::close(self.ring_fd);
        }
    }
}

#[cfg(target_os = "linux")]
impl IoUringPoll {
    fn new() -> Option<Self> {
        const IORING_FEAT_SINGLE_MMAP: u32 = 1;
        const IORING_OFF_SQ_RING: libc::off_t = 0;
        const IORING_OFF_CQ_RING: libc::off_t = 0x0800_0000;
        const IORING_OFF_SQES: libc::off_t = 0x1000_0000;

        let mut params = [0u8; 120];
        let ring_fd = unsafe {
            libc::syscall(libc::SYS_io_uring_setup, 8u32 as libc::c_uint, params.as_mut_ptr()) as i32
        };
        if ring_fd < 0 {
            return None;
        }
        let u32_at = |off: usize| -> u32 {
            u32::from_ne_bytes([params[off], params[off + 1], params[off + 2], params[off + 3]])
        };
        let sq_entries = u32_at(0) as usize;
        let cq_entries = u32_at(4) as usize;
        let features = u32_at(24);
        let sq_tail_off = u32_at(44) as usize;
        let sq_mask_off = u32_at(48) as usize;
        let sq_array_off = u32_at(64) as usize;
        let cq_head_off = u32_at(80) as usize;
        let cq_tail_off = u32_at(84) as usize;
        let cq_mask_off = u32_at(88) as usize;
        let cqes_off = u32_at(100) as usize;

        let mut sq_sz = sq_array_off + sq_entries * 4;
        let mut cq_sz = cqes_off + cq_entries * 16;
        if (features & IORING_FEAT_SINGLE_MMAP) != 0 {
            sq_sz = sq_sz.max(cq_sz);
            cq_sz = sq_sz;
        }
        let sq_ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                sq_sz,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_POPULATE,
                ring_fd,
                IORING_OFF_SQ_RING,
            )
        };
        if sq_ptr == libc::MAP_FAILED {
            unsafe { libc::close(ring_fd) };
            return None;
        }
        let cq_ptr = if (features & IORING_FEAT_SINGLE_MMAP) != 0 {
            sq_ptr
        } else {
            let p = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    cq_sz,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED | libc::MAP_POPULATE,
                    ring_fd,
                    IORING_OFF_CQ_RING,
                )
            };
            if p == libc::MAP_FAILED {
                unsafe {
                    libc::munmap(sq_ptr, sq_sz);
                    libc::close(ring_fd);
                }
                return None;
            }
            p
        };
        let sqes_sz = sq_entries * 64;
        let sqes = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                sqes_sz,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_POPULATE,
                ring_fd,
                IORING_OFF_SQES,
            )
        };
        if sqes == libc::MAP_FAILED {
            unsafe {
                if cq_ptr != sq_ptr {
                    libc::munmap(cq_ptr, cq_sz);
                }
                libc::munmap(sq_ptr, sq_sz);
                libc::close(ring_fd);
            }
            return None;
        }
        let sq_mask = unsafe { *(sq_ptr.cast::<u8>().add(sq_mask_off) as *const u32) };
        let cq_mask = unsafe { *(cq_ptr.cast::<u8>().add(cq_mask_off) as *const u32) };
        Some(Self {
            ring_fd,
            sq_ptr: sq_ptr.cast(),
            sq_sz,
            cq_ptr: cq_ptr.cast(),
            cq_sz,
            sqes: sqes.cast(),
            sqes_sz,
            sq_tail_off,
            sq_mask,
            sq_array_off,
            cq_head_off,
            cq_tail_off,
            cq_mask,
            cqes_off,
            rx_armed: false,
            stop_armed: false,
            use_multishot: true,
        })
    }

    #[allow(dead_code)]
    fn poll_readable(&mut self, fd: i32) -> bool {
        self.poll_readable_or_stop(fd, -1)
    }

    /// Persistent `IORING_OP_POLL_ADD` on `rx_fd` (multishot when supported) and optional `stop_fd`.
    /// Steady-state wakes on Linux 5.13+ submit 0 SQEs (`IORING_POLL_ADD_MULTI`).
    fn poll_readable_or_stop(&mut self, rx_fd: i32, stop_fd: i32) -> bool {
        use std::sync::atomic::{AtomicU32, Ordering};
        const IORING_OP_POLL_ADD: u8 = 6;
        const IORING_ENTER_GETEVENTS: u32 = 1;
        const IORING_POLL_ADD_MULTI: u32 = 1;
        const IORING_CQE_F_MORE: u32 = 1 << 1;
        unsafe {
            loop {
                let sq_tail_atom = &*(self.sq_ptr.add(self.sq_tail_off) as *const AtomicU32);
                let mut tail = sq_tail_atom.load(Ordering::Relaxed);
                let mut to_submit = 0u32;

                if !self.rx_armed {
                    let idx = (tail & self.sq_mask) as usize;
                    let sqe = &mut *self.sqes.add(idx);
                    sqe.fill(0);
                    sqe[0] = IORING_OP_POLL_ADD;
                    sqe[4..8].copy_from_slice(&rx_fd.to_ne_bytes());
                    let multi = if self.use_multishot { IORING_POLL_ADD_MULTI } else { 0 };
                    sqe[24..28].copy_from_slice(&multi.to_ne_bytes());
                    sqe[28..32].copy_from_slice(&(libc::POLLIN as u32).to_ne_bytes());
                    sqe[32..40].copy_from_slice(&1u64.to_ne_bytes());
                    *(self.sq_ptr.add(self.sq_array_off) as *mut u32).add(idx) = idx as u32;
                    tail = tail.wrapping_add(1);
                    self.rx_armed = true;
                    to_submit += 1;
                }
                if stop_fd >= 0 && !self.stop_armed {
                    let idx = (tail & self.sq_mask) as usize;
                    let sqe = &mut *self.sqes.add(idx);
                    sqe.fill(0);
                    sqe[0] = IORING_OP_POLL_ADD;
                    sqe[4..8].copy_from_slice(&stop_fd.to_ne_bytes());
                    sqe[28..32].copy_from_slice(&(libc::POLLIN as u32).to_ne_bytes());
                    sqe[32..40].copy_from_slice(&2u64.to_ne_bytes());
                    *(self.sq_ptr.add(self.sq_array_off) as *mut u32).add(idx) = idx as u32;
                    tail = tail.wrapping_add(1);
                    self.stop_armed = true;
                    to_submit += 1;
                }
                if to_submit > 0 {
                    sq_tail_atom.store(tail, Ordering::Release);
                }

                loop {
                    let ret = libc::syscall(
                        libc::SYS_io_uring_enter,
                        self.ring_fd,
                        to_submit,
                        1u32,
                        IORING_ENTER_GETEVENTS,
                        std::ptr::null::<libc::c_void>(),
                        0usize,
                    );
                    to_submit = 0;
                    if ret < 0 {
                        if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                            continue;
                        }
                        return false;
                    }
                    break;
                }

                let cq_head_atom = &*(self.cq_ptr.add(self.cq_head_off) as *const AtomicU32);
                let cq_tail_atom = &*(self.cq_ptr.add(self.cq_tail_off) as *const AtomicU32);
                let mut head = cq_head_atom.load(Ordering::Relaxed);
                let ctail = cq_tail_atom.load(Ordering::Acquire);
                let mut woke_rx = false;
                let mut stopped = false;
                let mut retry_oneshot = false;
                while head != ctail {
                    let cqe_ptr =
                        self.cq_ptr.add(self.cqes_off + ((head & self.cq_mask) as usize) * 16);
                    let user_data = *(cqe_ptr as *const u64);
                    let res = *(cqe_ptr.add(8) as *const i32);
                    let cqe_flags = *(cqe_ptr.add(12) as *const u32);
                    if user_data == 1 {
                        if res == -libc::EINVAL && self.use_multishot {
                            self.use_multishot = false;
                            self.rx_armed = false;
                            retry_oneshot = true;
                        } else {
                            if (cqe_flags & IORING_CQE_F_MORE) == 0 {
                                self.rx_armed = false;
                            }
                            if res > 0 {
                                woke_rx = true;
                            }
                        }
                    } else if user_data == 2 {
                        self.stop_armed = false;
                        stopped = true;
                    }
                    head = head.wrapping_add(1);
                }
                cq_head_atom.store(head, Ordering::Release);
                if retry_oneshot && !stopped {
                    continue;
                }
                return woke_rx && !stopped;
            }
        }
    }
}

#[cfg(unix)]
struct ShmRingTransport {
    region: ShmRegion,
    doorbell: Option<tokio::net::UnixStream>,
    rx_async_fd: Option<tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>>,
    tx_event_fd: Option<i32>,
}

#[cfg(unix)]
impl Drop for ShmRingTransport {
    fn drop(&mut self) {
        if let Some(fd) = self.tx_event_fd.take() {
            unsafe { libc::close(fd) };
        }
    }
}

#[cfg(unix)]
impl ShmRingTransport {
    async fn connect(path: &str) -> Result<Self, String> {
        let region = ShmRegion::open_or_create(path, false)?;
        let bell_path = format!("{path}.bell");
        let doorbell = tokio::net::UnixStream::connect(&bell_path).await.ok();
        Ok(Self {
            region,
            doorbell,
            rx_async_fd: None,
            tx_event_fd: None,
        })
    }

    fn from_fds(shm_fd: i32, rx_event_fd: Option<i32>, tx_event_fd: Option<i32>) -> Result<Self, String> {
        use std::os::fd::FromRawFd;
        let region = ShmRegion::from_raw_fd(shm_fd)?;
        let rx_async_fd = match rx_event_fd {
            Some(fd) => {
                unsafe {
                    let fl = libc::fcntl(fd, libc::F_GETFL, 0);
                    if fl >= 0 {
                        libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
                    }
                }
                // SAFETY: `owned` is a valid non-blocking eventfd owned exclusively by `AsyncFd`.
                unsafe {
                    let owned = std::os::fd::OwnedFd::from_raw_fd(fd);
                    tokio::io::unix::AsyncFd::register_with_interest(
                        owned,
                        tokio::io::Interest::READABLE,
                    )
                }
                .ok()
            }
            None => None,
        };
        Ok(Self {
            region,
            doorbell: None,
            rx_async_fd,
            tx_event_fd,
        })
    }

    async fn send_slice(&mut self, kind: u8, bytes: &[u8]) -> Result<usize, Error> {
        use std::sync::atomic::Ordering;
        loop {
            if self.region.atomic_u32(76).load(Ordering::Acquire) != 0 {
                return Err(wire_error("SHM peer closed"));
            }
            if self.region.c2s_write(kind, bytes) {
                if self.region.atomic_u32(72).swap(0, Ordering::AcqRel) != 0 {
                    if let Some(fd) = self.tx_event_fd {
                        let one = 1u64;
                        unsafe { libc::write(fd, (&one as *const u64).cast(), 8) };
                    } else if let Some(bell) = self.doorbell.as_mut() {
                        let _ = bell.try_write(&[1u8]);
                    }
                }
                return Ok(5 + bytes.len());
            }
            tokio::time::sleep(std::time::Duration::from_micros(50)).await;
        }
    }

    async fn send_frame(&mut self, frame: Message) -> Result<usize, Error> {
        use std::sync::atomic::Ordering;
        match &frame {
            Message::Text(t) => self.send_slice(TP3_UNIX_FRAME_TEXT, t.as_bytes()).await,
            Message::Binary(b) => self.send_slice(TP3_UNIX_FRAME_BINARY, b).await,
            Message::Close(_) => {
                self.region.atomic_u32(76).store(1, Ordering::Release);
                if let Some(fd) = self.tx_event_fd {
                    let one = 1u64;
                    unsafe { libc::write(fd, (&one as *const u64).cast(), 8) };
                }
                Ok(0)
            }
            _ => Ok(0),
        }
    }

    fn try_next_binary_into(&mut self, dst: &mut Vec<u8>) -> Option<Result<(), Error>> {
        let kind = shm_ring_peek_kind(
            self.region.s2c_data(),
            self.region.atomic_u32(12),
            self.region.atomic_u32(16),
        )?;
        if kind != TP3_UNIX_FRAME_BINARY && kind != TP3_UNIX_FRAME_RAW_BIN {
            return None;
        }
        match shm_ring_read_into(
            self.region.s2c_data(),
            self.region.atomic_u32(12),
            self.region.atomic_u32(16),
            dst,
        )? {
            Ok(_) => Some(Ok(())),
            Err(e) => Some(Err(wire_error(e))),
        }
    }

    async fn next_frame_into(&mut self, dst: &mut Vec<u8>) -> Option<Result<u8, Error>> {
        use std::sync::atomic::Ordering;
        let mut spins = 0u32;
        loop {
            if let Some(res) = shm_ring_read_into(
                self.region.s2c_data(),
                self.region.atomic_u32(12),
                self.region.atomic_u32(16),
                dst,
            ) {
                return Some(res.map_err(wire_error));
            }
            if self.region.atomic_u32(76).load(Ordering::Acquire) != 0 {
                return None;
            }
            if spins < 16 {
                spins += 1;
                tokio::task::yield_now().await;
            } else if let Some(rx_async) = self.rx_async_fd.as_ref() {
                self.region.atomic_u32(20).store(1, Ordering::Release);
                if self.region.atomic_u32(12).load(Ordering::Acquire)
                    != self.region.atomic_u32(16).load(Ordering::Relaxed)
                {
                    self.region.atomic_u32(20).store(0, Ordering::Relaxed);
                    continue;
                }
                // Zero-thread-hop wakeup directly inside Tokio's reactor via AsyncFd on eventfd
                if let Ok(mut guard) = rx_async.readable().await {
                    use std::os::fd::AsRawFd;
                    let mut val = 0u64;
                    let fd = rx_async.get_ref().as_raw_fd();
                    unsafe {
                        while libc::read(fd, (&mut val as *mut u64).cast(), 8) > 0 {}
                    }
                    guard.clear_ready();
                }
                self.region.atomic_u32(20).store(0, Ordering::Relaxed);
                spins = 0;
            } else if let Some(bell) = self.doorbell.as_mut() {
                self.region.atomic_u32(20).store(1, Ordering::Release);
                // Re-check after arming doorbell to prevent lost wakeup
                if self.region.atomic_u32(12).load(Ordering::Acquire)
                    != self.region.atomic_u32(16).load(Ordering::Relaxed)
                {
                    self.region.atomic_u32(20).store(0, Ordering::Relaxed);
                    continue;
                }
                if bell.readable().await.is_ok() {
                    let mut drain = [0u8; 64];
                    let _ = bell.try_read(&mut drain);
                }
                self.region.atomic_u32(20).store(0, Ordering::Relaxed);
                spins = 0;
            } else {
                tokio::time::sleep(std::time::Duration::from_micros(100)).await;
            }
        }
    }

    async fn next_frame(&mut self) -> Option<Result<Message, Error>> {
        let mut payload = Vec::new();
        match self.next_frame_into(&mut payload).await? {
            Ok(TP3_UNIX_FRAME_TEXT) => match String::from_utf8(payload) {
                Ok(s) => Some(Ok(Message::Text(s.into()))),
                Err(_) => Some(Err(wire_error("Invalid UTF-8 in SHM text frame"))),
            },
            Ok(TP3_UNIX_FRAME_BINARY | TP3_UNIX_FRAME_RAW_BIN) => {
                Some(Ok(Message::Binary(payload.into())))
            }
            Ok(TP3_UNIX_FRAME_CLOSE) => Some(Ok(Message::Close(None))),
            Ok(_) => Some(Err(wire_error("Unknown SHM frame kind"))),
            Err(e) => Some(Err(e)),
        }
    }
}

#[cfg(unix)]
fn recv_scm_rights_fds(sock_fd: i32) -> std::io::Result<Vec<i32>> {
    let mut tag = 0u8;
    let mut iov = libc::iovec {
        iov_base: (&mut tag as *mut u8).cast(),
        iov_len: 1,
    };
    let mut cbuf = [0u64; 8];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cbuf.as_mut_ptr().cast();
    msg.msg_controllen = std::mem::size_of_val(&cbuf) as _;

    #[cfg(any(target_os = "linux", target_os = "android"))]
    let flags = libc::MSG_CMSG_CLOEXEC;
    // Apple systems have no such flag: each descriptor is marked below.
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let flags = 0;
    let n = unsafe { libc::recvmsg(sock_fd, &mut msg, flags) };
    if n < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if n == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "peer closed unix socket before SCM_RIGHTS",
        ));
    }
    let mut out = Vec::new();
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let data_len = (*cmsg).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                let count = (data_len / std::mem::size_of::<i32>()).min(4);
                let ptr = libc::CMSG_DATA(cmsg) as *const i32;
                for i in 0..count {
                    let fd = std::ptr::read_unaligned(ptr.add(i));
                    #[cfg(not(any(target_os = "linux", target_os = "android")))]
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                    out.push(fd);
                }
                break;
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }
    Ok(out)
}

#[cfg(unix)]
fn auto_discover_local_unix_socket(input: &str) -> Option<String> {
    if std::env::var("HEXU_UI_PREFER_UNIX_TP3").ok().as_deref() == Some("0") {
        return None;
    }
    let trimmed = input.trim();
    let is_local_ws = trimmed.starts_with("ws://127.0.0.1:")
        || trimmed.starts_with("ws://localhost:")
        || trimmed.starts_with("ws://[::1]:");
    if !is_local_ws {
        return None;
    }
    if let Ok(explicit) = std::env::var("PASEO_TP3_UNIX_SOCKET") {
        let p = explicit.trim();
        if !p.is_empty() && std::path::Path::new(p).exists() {
            return Some(p.to_owned());
        }
    }
    socket_in(&crate::places::paseo_home()?, trimmed)
}

/// The socket of the daemon in `home`, if that is the one at the address `url`. Another daemon on this
/// computer has another port.
#[cfg(unix)]
fn socket_in(home: &std::path::Path, url: &str) -> Option<String> {
    let port = |authority: &str| authority.rsplit_once(':')?.1.parse::<u16>().ok();
    let asked = port(url.split_once("://")?.1.split(['/', '?', '#']).next()?)?;
    let lock: serde_json::Value = serde_json::from_slice(&std::fs::read(home.join("paseo.pid")).ok()?).ok()?;
    let sock = home.join("tp3.sock");
    (port(lock.get("listen")?.as_str()?)? == asked && sock.exists()).then(|| sock.to_str().map(str::to_owned))?
}

/// A socket read can contain several frames. Leave the unread suffix in place until refill.
struct FrameBuffer {
    bytes: Vec<u8>,
    start: usize,
}

impl FrameBuffer {
    fn new() -> Self {
        Self { bytes: Vec::with_capacity(8192), start: 0 }
    }

    fn append(&mut self, chunk: &[u8]) {
        if self.start != 0 {
            self.bytes.drain(..self.start);
            self.start = 0;
        }
        self.bytes.extend_from_slice(chunk);
    }

    fn take(
        &mut self,
        dst: &mut Vec<u8>,
        binary_only: bool,
        too_large: &'static str,
    ) -> Option<Result<u8, Error>> {
        let unread = &self.bytes[self.start..];
        let &[kind, a, b, c, d, ..] = unread else { return None };
        if binary_only && !matches!(kind, TP3_UNIX_FRAME_BINARY | TP3_UNIX_FRAME_RAW_BIN) {
            return None;
        }
        let len = u32::from_le_bytes([a, b, c, d]) as usize;
        if len > TP3_UNIX_MAX_FRAME_BYTES {
            return Some(Err(wire_error(too_large)));
        }
        let payload = unread.get(5..5 + len)?;
        dst.clear();
        dst.extend_from_slice(payload);
        if unread.len() == 5 + len {
            self.bytes.clear();
            self.start = 0;
        } else {
            self.start += 5 + len;
        }
        Some(Ok(kind))
    }
}

#[cfg(unix)]
struct UnixTransport {
    stream: tokio::net::UnixStream,
    rx_buf: FrameBuffer,
}

#[cfg(unix)]
impl UnixTransport {
    async fn connect(path: &str) -> Result<Self, String> {
        let stream = tokio::net::UnixStream::connect(path)
            .await
            .map_err(|e| format!("Unix TP3 connect failed ({path}): {e}"))?;
        Ok(Self {
            stream,
            rx_buf: FrameBuffer::new(),
        })
    }

    async fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), Error> {
        while !bytes.is_empty() {
            self.stream.writable().await.map_err(Error::Io)?;
            match self.stream.try_write(bytes) {
                Ok(0) => {
                    return Err(Error::Io(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "Unix TP3 write zero",
                    )));
                }
                Ok(n) => bytes = &bytes[n..],
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(Error::Io(e)),
            }
        }
        Ok(())
    }

    async fn write_frame_vectored(&mut self, kind: u8, payload: &[u8]) -> Result<usize, Error> {
        let mut hdr = [0u8; 5];
        hdr[0] = kind;
        hdr[1..5].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        // Coalesce small frames (<= 4 KiB) into a single stack write; use writev for larger frames
        if payload.len() <= 4096 {
            let mut stack = [0u8; 5 + 4096];
            stack[..5].copy_from_slice(&hdr);
            stack[5..5 + payload.len()].copy_from_slice(payload);
            self.write_all(&stack[..5 + payload.len()]).await?;
            return Ok(5 + payload.len());
        }
        let mut h_off = 0usize;
        let mut p_off = 0usize;
        while h_off < 5 || p_off < payload.len() {
            self.stream.writable().await.map_err(Error::Io)?;
            let written = if h_off < 5 {
                let bufs = [
                    std::io::IoSlice::new(&hdr[h_off..]),
                    std::io::IoSlice::new(&payload[p_off..]),
                ];
                self.stream.try_write_vectored(&bufs)
            } else {
                self.stream.try_write(&payload[p_off..])
            };
            match written {
                Ok(0) => {
                    return Err(Error::Io(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "Unix TP3 write zero",
                    )));
                }
                Ok(n) => {
                    let h_rem = 5 - h_off;
                    if n <= h_rem {
                        h_off += n;
                    } else {
                        h_off = 5;
                        p_off += n - h_rem;
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(Error::Io(e)),
            }
        }
        Ok(5 + payload.len())
    }

    async fn send_frame(&mut self, frame: Message) -> Result<usize, Error> {
        match frame {
            Message::Text(text) => self.write_frame_vectored(TP3_UNIX_FRAME_TEXT, text.as_bytes()).await,
            Message::Binary(bytes) => self.write_frame_vectored(TP3_UNIX_FRAME_BINARY, &bytes).await,
            Message::Close(_) => {
                let hdr = [TP3_UNIX_FRAME_CLOSE, 0, 0, 0, 0];
                let _ = self.write_all(&hdr).await;
                Ok(0)
            }
            _ => Ok(0),
        }
    }

    const TOO_LARGE: &'static str = "Unix TP3 frame exceeds limit";

    fn try_next_binary_into(&mut self, dst: &mut Vec<u8>) -> Option<Result<(), Error>> {
        self.rx_buf.take(dst, true, Self::TOO_LARGE).map(|result| result.map(|_| ()))
    }

    async fn next_frame_into(&mut self, dst: &mut Vec<u8>) -> Option<Result<u8, Error>> {
        loop {
            if let Some(frame) = self.rx_buf.take(dst, false, Self::TOO_LARGE) {
                return Some(frame);
            }
            if let Err(e) = self.stream.readable().await {
                return Some(Err(Error::Io(e)));
            }
            let mut tmp = [0u8; 8192];
            match self.stream.try_read(&mut tmp) {
                Ok(0) => return None,
                Ok(n) => self.rx_buf.append(&tmp[..n]),
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(e) => return Some(Err(Error::Io(e))),
            }
        }
    }

    async fn next_frame(&mut self) -> Option<Result<Message, Error>> {
        let mut payload = Vec::new();
        match self.next_frame_into(&mut payload).await? {
            Ok(TP3_UNIX_FRAME_TEXT) => match String::from_utf8(payload) {
                Ok(s) => Some(Ok(Message::Text(s.into()))),
                Err(_) => Some(Err(wire_error("Invalid UTF-8 in Unix TP3 text frame"))),
            },
            Ok(TP3_UNIX_FRAME_BINARY | TP3_UNIX_FRAME_RAW_BIN) => {
                Some(Ok(Message::Binary(payload.into())))
            }
            Ok(TP3_UNIX_FRAME_CLOSE) => Some(Ok(Message::Close(None))),
            Ok(_) => Some(Err(wire_error("Unknown Unix TP3 frame kind"))),
            Err(e) => Some(Err(e)),
        }
    }
}

/// Zero-allocation inbound frame descriptor returned by `DaemonSocket::next_into`.
pub enum InboundMsg {
    /// Caller's reused scratch buffer holds a binary frame (SHM / Unix fast path).
    ScratchBinary,
    /// Caller's reused scratch buffer holds a UTF-8 text frame (SHM / Unix fast path).
    ScratchText,
    /// WebSocket or control frame (Ping, Pong, Close, or WS Text/Binary).
    Ws(Message),
}

/// Raw unmasked 5-byte-framed TP3 TCP transport (`tp3+tcp://host:port`) with `TCP_NODELAY`
/// and vectored writes (zero WebSocket framing/masking overhead on LAN/VPC/Tailscale links).
struct TcpTransport {
    stream: tokio::net::TcpStream,
    rx_buf: FrameBuffer,
}

impl TcpTransport {
    async fn connect(addr: &str) -> Result<Self, String> {
        let stream = tokio::time::timeout(std::time::Duration::from_secs(12), tokio::net::TcpStream::connect(addr))
            .await
            .map_err(|_| "Connection timed out")?
            .map_err(|e| format!("TCP TP3 connect failed ({addr}): {e}"))?;
        let _ = stream.set_nodelay(true);
        Ok(Self {
            stream,
            rx_buf: FrameBuffer::new(),
        })
    }

    async fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), Error> {
        while !bytes.is_empty() {
            self.stream.writable().await.map_err(Error::Io)?;
            match self.stream.try_write(bytes) {
                Ok(0) => {
                    return Err(Error::Io(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "TCP TP3 write zero",
                    )));
                }
                Ok(n) => bytes = &bytes[n..],
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(Error::Io(e)),
            }
        }
        Ok(())
    }

    async fn write_frame_vectored(&mut self, kind: u8, payload: &[u8]) -> Result<usize, Error> {
        let mut hdr = [0u8; 5];
        hdr[0] = kind;
        hdr[1..5].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        if payload.len() <= 4096 {
            let mut stack = [0u8; 5 + 4096];
            stack[..5].copy_from_slice(&hdr);
            stack[5..5 + payload.len()].copy_from_slice(payload);
            self.write_all(&stack[..5 + payload.len()]).await?;
            return Ok(5 + payload.len());
        }
        let mut h_off = 0usize;
        let mut p_off = 0usize;
        while h_off < 5 || p_off < payload.len() {
            self.stream.writable().await.map_err(Error::Io)?;
            let written = if h_off < 5 {
                let bufs = [
                    std::io::IoSlice::new(&hdr[h_off..]),
                    std::io::IoSlice::new(&payload[p_off..]),
                ];
                self.stream.try_write_vectored(&bufs)
            } else {
                self.stream.try_write(&payload[p_off..])
            };
            match written {
                Ok(0) => {
                    return Err(Error::Io(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "TCP TP3 write zero",
                    )));
                }
                Ok(n) => {
                    let h_rem = 5 - h_off;
                    if n <= h_rem {
                        h_off += n;
                    } else {
                        h_off = 5;
                        p_off += n - h_rem;
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(Error::Io(e)),
            }
        }
        Ok(5 + payload.len())
    }

    async fn send_frame(&mut self, frame: Message) -> Result<usize, Error> {
        match frame {
            Message::Text(text) => self.write_frame_vectored(TP3_UNIX_FRAME_TEXT, text.as_bytes()).await,
            Message::Binary(bytes) => self.write_frame_vectored(TP3_UNIX_FRAME_BINARY, &bytes).await,
            Message::Close(_) => {
                let hdr = [TP3_UNIX_FRAME_CLOSE, 0, 0, 0, 0];
                let _ = self.write_all(&hdr).await;
                Ok(0)
            }
            _ => Ok(0),
        }
    }

    const TOO_LARGE: &'static str = "TCP TP3 frame exceeds limit";

    fn try_next_binary_into(&mut self, dst: &mut Vec<u8>) -> Option<Result<(), Error>> {
        self.rx_buf.take(dst, true, Self::TOO_LARGE).map(|result| result.map(|_| ()))
    }

    async fn next_frame_into(&mut self, dst: &mut Vec<u8>) -> Option<Result<u8, Error>> {
        loop {
            if let Some(frame) = self.rx_buf.take(dst, false, Self::TOO_LARGE) {
                return Some(frame);
            }
            if let Err(e) = self.stream.readable().await {
                return Some(Err(Error::Io(e)));
            }
            let mut tmp = [0u8; 8192];
            match self.stream.try_read(&mut tmp) {
                Ok(0) => return None,
                Ok(n) => self.rx_buf.append(&tmp[..n]),
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(e) => return Some(Err(Error::Io(e))),
            }
        }
    }

    async fn next_frame(&mut self) -> Option<Result<Message, Error>> {
        let mut payload = Vec::new();
        match self.next_frame_into(&mut payload).await? {
            Ok(TP3_UNIX_FRAME_TEXT) => match String::from_utf8(payload) {
                Ok(s) => Some(Ok(Message::Text(s.into()))),
                Err(_) => Some(Err(wire_error("Invalid UTF-8 in TCP TP3 text frame"))),
            },
            Ok(TP3_UNIX_FRAME_BINARY | TP3_UNIX_FRAME_RAW_BIN) => {
                Some(Ok(Message::Binary(payload.into())))
            }
            Ok(TP3_UNIX_FRAME_CLOSE) => Some(Ok(Message::Close(None))),
            Ok(_) => Some(Err(wire_error("Unknown TCP TP3 frame kind"))),
            Err(e) => Some(Err(e)),
        }
    }
}

enum Transport {
    Ws(relay::Socket),
    Tcp(TcpTransport),
    #[cfg(unix)]
    Unix(UnixTransport),
    #[cfg(unix)]
    Shm(ShmRingTransport),
}

pub struct DaemonSocket {
    transport: Transport,
    channel: Option<relay::Channel>,
    tp: Option<TurbopaseoClientSession>,
}

impl DaemonSocket {
    pub async fn connect(
        input: &str,
        password: Option<&str>,
    ) -> Result<(Self, Option<String>), String> {
        if let Some(tcp_addr) = input.strip_prefix("tp3+tcp://") {
            let tcp = TcpTransport::connect(tcp_addr).await?;
            let password = password.filter(|pw| !pw.is_empty()).map(str::to_owned);
            wire_telemetry_reset();
            wire_telemetry_set_transport(TP_TRANSPORT_UNIX);
            return Ok((
                Self {
                    transport: Transport::Tcp(tcp),
                    channel: None,
                    tp: None,
                },
                password,
            ));
        }

        #[cfg(unix)]
        if let Some(shm_path) = input.strip_prefix("tp3+shm://") {
            let shm = ShmRingTransport::connect(shm_path).await?;
            let password = password.filter(|pw| !pw.is_empty()).map(str::to_owned);
            wire_telemetry_reset();
            wire_telemetry_set_transport(TP_TRANSPORT_SHM);
            return Ok((
                Self {
                    transport: Transport::Shm(shm),
                    channel: None,
                    tp: None,
                },
                password,
            ));
        }

        #[cfg(unix)]
        if let Some(sock_path) = input
            .strip_prefix("tp3+unix://")
            .or_else(|| input.strip_prefix("unix://"))
        {
            let unix = UnixTransport::connect(sock_path).await?;
            let password = password.filter(|pw| !pw.is_empty()).map(str::to_owned);
            wire_telemetry_reset();
            wire_telemetry_set_transport(TP_TRANSPORT_UNIX);
            return Ok((
                Self {
                    transport: Transport::Unix(unix),
                    channel: None,
                    tp: None,
                },
                password,
            ));
        }

        #[cfg(unix)]
        if let Some(sock_path) = auto_discover_local_unix_socket(input)
            && let Ok(unix) = UnixTransport::connect(&sock_path).await
        {
            let password = password.filter(|pw| !pw.is_empty()).map(str::to_owned);
            wire_telemetry_reset();
            wire_telemetry_set_transport(TP_TRANSPORT_UNIX);
            return Ok((
                Self {
                    transport: Transport::Unix(unix),
                    channel: None,
                    tp: None,
                },
                password,
            ));
        }

        let connection = Connection::parse(input)?;
        let max = if connection.relay.is_some() {
            relay::MAX_MESSAGE
        } else {
            128 * 1024 * 1024
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(max))
            .max_frame_size(Some(max));
        let mut socket = connection.open_socket(Some(config), true).await?;
        let (channel, link_password) = match connection.relay {
            Some(relay) => (
                Some(relay::Channel::open(&mut socket, &relay.key).await?),
                relay.password,
            ),
            None => (None, None),
        };
        let password = password
            .filter(|pw| !pw.is_empty())
            .map(str::to_owned)
            .or(link_password);
        wire_telemetry_reset();
        wire_telemetry_set_transport(TP_TRANSPORT_WS);
        Ok((
            Self {
                transport: Transport::Ws(socket),
                channel,
                tp: None,
            },
            password,
        ))
    }

    pub fn is_unix_tp3(&self) -> bool {
        #[cfg(unix)]
        {
            matches!(self.transport, Transport::Unix(_))
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Upgrade an active local Unix TP3 socket into an anonymous `memfd` + `eventfd` SHM ring
    /// passed over `SCM_RIGHTS` by the daemon (`server_info.tp3Shm.fdPass == true`).
    pub async fn upgrade_to_shm_fd(&mut self) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let Transport::Unix(unix) = &mut self.transport else {
                return false;
            };
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
            let fds = loop {
                match unix.stream.try_io(tokio::io::Interest::READABLE, || {
                    recv_scm_rights_fds(unix.stream.as_raw_fd())
                }) {
                    Ok(fds) if !fds.is_empty() => break fds,
                    Ok(_) => return false,
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        match tokio::time::timeout_at(deadline, unix.stream.readable()).await {
                            Ok(Ok(())) => continue,
                            _ => return false,
                        }
                    }
                    Err(_) => return false,
                }
            };
            let shm_fd = fds[0];
            let rx_bell = fds.get(1).copied();
            let tx_bell = fds.get(2).copied();
            match ShmRingTransport::from_fds(shm_fd, rx_bell, tx_bell) {
                Ok(shm) => {
                    self.transport = Transport::Shm(shm);
                    wire_telemetry_set_transport(TP_TRANSPORT_SHM);
                    true
                }
                Err(err) => {
                    log::debug!("TP3 memfd SHM upgrade failed: {err}");
                    if let Some(fd) = rx_bell {
                        unsafe { libc::close(fd) };
                    }
                    if let Some(fd) = tx_bell {
                        unsafe { libc::close(fd) };
                    }
                    false
                }
            }
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Upgrade an active local Unix TP3 socket into a lock-free SPSC shared-memory ring
    /// announced by the daemon in `server_info.tp3Shm.path`. Falls back to Unix on failure.
    pub async fn upgrade_to_shm(&mut self, shm_path: &str) -> bool {
        #[cfg(unix)]
        {
            if !matches!(self.transport, Transport::Unix(_)) {
                return false;
            }
            match ShmRingTransport::connect(shm_path).await {
                Ok(shm) => {
                    self.transport = Transport::Shm(shm);
                    wire_telemetry_set_transport(TP_TRANSPORT_SHM);
                    true
                }
                Err(err) => {
                    log::debug!("TP3 SHM upgrade unavailable ({shm_path}): {err}");
                    false
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = shm_path;
            false
        }
    }

    pub fn enable_turbopaseo(&mut self, version: u8) {
        if version > 0 && self.tp.is_none() {
            let mut session = TurbopaseoClientSession::with_version(version);
            session.set_zstd_decoder(decode_zstd_ruzstd);
            let actual = session.version();
            self.tp = Some(session);
            wire_telemetry_set_version(actual);
        }
    }

    pub fn is_turbopaseo(&self) -> bool {
        self.tp.is_some()
    }

    pub fn tp_mut(&mut self) -> Option<&mut TurbopaseoClientSession> {
        self.tp.as_mut()
    }

    #[allow(dead_code)]
    pub fn decode_tp_frame(
        &mut self,
        frame: &[u8],
        out: &mut Vec<TpInboundMessage>,
    ) -> Result<(), &'static str> {
        let Some(tp) = self.tp.as_mut() else {
            return Err("turbopaseo not enabled");
        };
        let before = out.len();
        let t0 = Instant::now();
        let res = tp.decode_frame(frame, out);
        if res.is_ok() {
            let count = out.len().saturating_sub(before);
            wire_telemetry_record_decode(count, t0.elapsed().as_nanos() as u64);
        }
        res
    }

    /// Zero-copy streaming decode visitor for inbound TP1/TP3 frames.
    pub fn decode_tp_frame_ref(
        &mut self,
        frame: &[u8],
        mut on_msg: impl FnMut(TpInboundRef<'_>),
    ) -> Result<(), &'static str> {
        let Some(tp) = self.tp.as_mut() else {
            return Err("turbopaseo not enabled");
        };
        let mut count = 0usize;
        let t0 = Instant::now();
        let res = tp.decode_frame_ref(frame, |msg| {
            count += 1;
            on_msg(msg);
        });
        if res.is_ok() {
            wire_telemetry_record_decode(count, t0.elapsed().as_nanos() as u64);
        }
        res
    }

    pub async fn send_json(&mut self, text: String) -> Result<(), Error> {
        if let Some(tp) = self.tp.as_mut()
            && let Some(bytes) = tp.encode_json_request(&text)
        {
            return self.send(Message::Binary(bytes.into())).await;
        }
        self.send(Message::Text(text.into())).await
    }

    pub async fn send_json_batch(&mut self, messages: &[String]) -> Result<(), Error> {
        if messages.is_empty() {
            return Ok(());
        }
        if let Some(tp) = self.tp.as_mut()
            && let Some(bytes) = tp.encode_json_batch(messages)
        {
            return self.send(Message::Binary(bytes.into())).await;
        }
        for msg in messages {
            self.send(Message::Text(msg.clone().into())).await?;
        }
        Ok(())
    }

    /// Send typed outbound C2S operations directly as one TP1/TP3 binary frame without
    /// intermediate JSON serialization, falling back to legacy JSON text frames when non-TP.
    pub async fn send_ops_batch(&mut self, ops: &[TpC2sOp]) -> Result<(), Error> {
        if ops.is_empty() {
            return Ok(());
        }
        if let Some(tp) = self.tp.as_mut()
            && let Some(bytes) = tp.encode_ops_batch_ref(ops)
        {
            if self.channel.is_none() {
                let wire_len = bytes.len();
                match &mut self.transport {
                    #[cfg(unix)]
                    Transport::Shm(shm) => {
                        wire_telemetry_record_tx(wire_len);
                        shm.send_slice(TP3_UNIX_FRAME_BINARY, bytes).await?;
                        return Ok(());
                    }
                    #[cfg(unix)]
                    Transport::Unix(unix) => {
                        wire_telemetry_record_tx(wire_len);
                        unix.write_frame_vectored(TP3_UNIX_FRAME_BINARY, bytes).await?;
                        return Ok(());
                    }
                    Transport::Tcp(tcp) => {
                        wire_telemetry_record_tx(wire_len);
                        tcp.write_frame_vectored(TP3_UNIX_FRAME_BINARY, bytes).await?;
                        return Ok(());
                    }
                    Transport::Ws(_) => {}
                }
            }
            let owned = bytes.to_vec();
            return self.send(Message::Binary(owned.into())).await;
        }
        for op in ops {
            self.send(Message::Text(op.to_legacy_json().into())).await?;
        }
        Ok(())
    }

    pub async fn send(&mut self, frame: Message) -> Result<(), Error> {
        let frame = match (&mut self.channel, frame) {
            (Some(channel), Message::Text(text)) => {
                channel.send(text.to_string()).map_err(wire_error)?
            }
            (Some(channel), Message::Binary(bytes)) => {
                channel.send_binary(&bytes).map_err(wire_error)?
            }
            (_, frame) => frame,
        };
        let wire_len = match &frame {
            Message::Text(t) => t.len(),
            Message::Binary(b) => b.len(),
            _ => 0,
        };
        if wire_len > 0 {
            wire_telemetry_record_tx(wire_len);
        }
        match &mut self.transport {
            Transport::Ws(socket) => socket.send(frame).await,
            Transport::Tcp(tcp) => {
                tcp.send_frame(frame).await?;
                Ok(())
            }
            #[cfg(unix)]
            Transport::Unix(unix) => {
                unix.send_frame(frame).await?;
                Ok(())
            }
            #[cfg(unix)]
            Transport::Shm(shm) => {
                shm.send_frame(frame).await?;
                Ok(())
            }
        }
    }

    /// Non-blocking burst drain of immediately available binary frames on SHM / Unix / TCP transports.
    /// Leaves non-binary frames (text/close) untouched for the next `next_into` call.
    pub fn try_next_binary_into(&mut self, scratch: &mut Vec<u8>) -> Option<Result<(), Error>> {
        if self.channel.is_some() {
            return None;
        }
        let res = match &mut self.transport {
            #[cfg(unix)]
            Transport::Shm(shm) => shm.try_next_binary_into(scratch)?,
            #[cfg(unix)]
            Transport::Unix(unix) => unix.try_next_binary_into(scratch)?,
            Transport::Tcp(tcp) => tcp.try_next_binary_into(scratch)?,
            Transport::Ws(_) => return None,
        };
        if res.is_ok() && !scratch.is_empty() {
            wire_telemetry_record_rx(scratch.len());
        }
        Some(res)
    }

    /// Receive the next frame, reusing `scratch` on SHM, Unix, and TCP transports to avoid per-frame allocations.
    pub async fn next_into(&mut self, scratch: &mut Vec<u8>) -> Option<Result<InboundMsg, Error>> {
        if self.channel.is_none() {
            match &mut self.transport {
                #[cfg(unix)]
                Transport::Shm(shm) => {
                    let kind = match shm.next_frame_into(scratch).await? {
                        Ok(k) => k,
                        Err(e) => return Some(Err(e)),
                    };
                    if !scratch.is_empty() {
                        wire_telemetry_record_rx(scratch.len());
                    }
                    return match kind {
                        TP3_UNIX_FRAME_BINARY | TP3_UNIX_FRAME_RAW_BIN => {
                            Some(Ok(InboundMsg::ScratchBinary))
                        }
                        TP3_UNIX_FRAME_TEXT => Some(Ok(InboundMsg::ScratchText)),
                        TP3_UNIX_FRAME_CLOSE => Some(Ok(InboundMsg::Ws(Message::Close(None)))),
                        _ => Some(Err(wire_error("Unknown SHM frame kind"))),
                    };
                }
                #[cfg(unix)]
                Transport::Unix(unix) => {
                    let kind = match unix.next_frame_into(scratch).await? {
                        Ok(k) => k,
                        Err(e) => return Some(Err(e)),
                    };
                    if !scratch.is_empty() {
                        wire_telemetry_record_rx(scratch.len());
                    }
                    return match kind {
                        TP3_UNIX_FRAME_BINARY | TP3_UNIX_FRAME_RAW_BIN => {
                            Some(Ok(InboundMsg::ScratchBinary))
                        }
                        TP3_UNIX_FRAME_TEXT => Some(Ok(InboundMsg::ScratchText)),
                        TP3_UNIX_FRAME_CLOSE => Some(Ok(InboundMsg::Ws(Message::Close(None)))),
                        _ => Some(Err(wire_error("Unknown Unix TP3 frame kind"))),
                    };
                }
                Transport::Tcp(tcp) => {
                    let kind = match tcp.next_frame_into(scratch).await? {
                        Ok(k) => k,
                        Err(e) => return Some(Err(e)),
                    };
                    if !scratch.is_empty() {
                        wire_telemetry_record_rx(scratch.len());
                    }
                    return match kind {
                        TP3_UNIX_FRAME_BINARY | TP3_UNIX_FRAME_RAW_BIN => {
                            Some(Ok(InboundMsg::ScratchBinary))
                        }
                        TP3_UNIX_FRAME_TEXT => Some(Ok(InboundMsg::ScratchText)),
                        TP3_UNIX_FRAME_CLOSE => Some(Ok(InboundMsg::Ws(Message::Close(None)))),
                        _ => Some(Err(wire_error("Unknown TCP TP3 frame kind"))),
                    };
                }
                Transport::Ws(_) => {}
            }
        }
        self.next().await.map(|r| r.map(InboundMsg::Ws))
    }

    pub async fn next(&mut self) -> Option<Result<Message, Error>> {
        loop {
            let next_res = match &mut self.transport {
                Transport::Ws(socket) => socket.next().await?,
                Transport::Tcp(tcp) => tcp.next_frame().await?,
                #[cfg(unix)]
                Transport::Unix(unix) => unix.next_frame().await?,
                #[cfg(unix)]
                Transport::Shm(shm) => shm.next_frame().await?,
            };
            let frame = match next_res {
                Ok(frame) => frame,
                Err(error) => return Some(Err(error)),
            };
            let wire_len = match &frame {
                Message::Text(t) => t.len(),
                Message::Binary(b) => b.len(),
                _ => 0,
            };
            if wire_len > 0 {
                wire_telemetry_record_rx(wire_len);
            }
            let Some(channel) = &mut self.channel else {
                return Some(Ok(frame));
            };
            match channel.receive(frame) {
                Ok(Some(frame)) => return Some(Ok(frame)),
                Ok(None) => continue,
                Err(reason) => return Some(Err(wire_error(reason))),
            }
        }
    }

    pub async fn close(&mut self) -> Result<(), Error> {
        match &mut self.transport {
            Transport::Ws(socket) => socket.close(None).await,
            Transport::Tcp(tcp) => {
                let _ = tcp.send_frame(Message::Close(None)).await;
                Ok(())
            }
            #[cfg(unix)]
            Transport::Unix(unix) => {
                let _ = unix.send_frame(Message::Close(None)).await;
                Ok(())
            }
            #[cfg(unix)]
            Transport::Shm(shm) => {
                let _ = shm.send_frame(Message::Close(None)).await;
                Ok(())
            }
        }
    }
}

fn wire_error(reason: &'static str) -> Error {
    Error::Io(std::io::Error::other(reason))
}

const TP3_ZSTD_DICT: &[u8] = include_bytes!("tp3_zstd.dict");

fn decode_zstd_ruzstd(
    input: &[u8],
    out: &mut Vec<u8>,
    expected_len: usize,
) -> Result<(), &'static str> {
    thread_local! {
        static DECODER: std::cell::RefCell<ruzstd::decoding::FrameDecoder> = {
            let mut dec = ruzstd::decoding::FrameDecoder::new();
            if let Ok(dict) = ruzstd::decoding::Dictionary::decode_dict(TP3_ZSTD_DICT) {
                let _ = dec.add_dict(dict);
            }
            std::cell::RefCell::new(dec)
        };
    }
    DECODER.with(|cell| {
        let mut dec = cell.borrow_mut();
        let mut cursor = input;
        dec.reset(&mut cursor)
            .map_err(|_| "TP3 zstd header decode failed")?;
        out.clear();
        out.reserve(expected_len);
        while !dec.is_finished() {
            let remaining = expected_len.saturating_sub(out.len());
            let _ = dec
                .decode_blocks(
                    &mut cursor,
                    ruzstd::decoding::BlockDecodingStrategy::UptoBytes(remaining.saturating_add(1)),
                )
                .map_err(|_| "TP3 zstd block decode failed")?;
            if out.len().saturating_add(dec.can_collect()) > expected_len {
                return Err("TP3 zstd decompressed length exceeded");
            }
            dec.collect_to_writer(&mut *out)
                .map_err(|_| "TP3 zstd collect failed")?;
        }
        if dec.can_collect() > 0 {
            if out.len().saturating_add(dec.can_collect()) > expected_len {
                return Err("TP3 zstd decompressed length exceeded");
            }
            dec.collect_to_writer(&mut *out)
                .map_err(|_| "TP3 zstd collect failed")?;
        }
        if out.len() != expected_len {
            return Err("TP3 zstd decompressed length mismatch");
        }
        Ok(())
    })
}

#[cfg(test)]
mod frame_tests {
    use super::*;

    #[test]
    fn buffered_burst_advances_without_moving_the_tail() {
        let mut frames = FrameBuffer::new();
        let mut dst = Vec::new();
        let mut wire = Vec::new();
        for i in 0..128u8 {
            wire.extend_from_slice(&[TP3_UNIX_FRAME_BINARY, 59, 0, 0, 0]);
            wire.extend_from_slice(&[i; 59]);
        }
        frames.append(&wire);
        for i in 0..128u8 {
            assert_eq!(frames.start, usize::from(i) * 64);
            assert_eq!(frames.bytes.len(), wire.len());
            let kind = frames.take(&mut dst, true, TcpTransport::TOO_LARGE).unwrap().unwrap();
            assert_eq!(kind, TP3_UNIX_FRAME_BINARY);
            assert_eq!(dst, [i; 59]);
        }
        assert!(frames.bytes.is_empty());
    }

    #[test]
    fn partial_frames_and_nonbinary_probes_preserve_order_and_scratch() {
        let wire = [
            TP3_UNIX_FRAME_BINARY, 1, 0, 0, 0, 42,
            TP3_UNIX_FRAME_TEXT, 2, 0, 0, 0, b'o', b'k',
            TP3_UNIX_FRAME_RAW_BIN, 1, 0, 0, 0, 99,
            TP3_UNIX_FRAME_CLOSE, 0, 0, 0, 0,
        ];
        for split in 6..13 {
            let mut frames = FrameBuffer::new();
            let mut dst = Vec::new();
            frames.append(&wire[..split]);
            let take = |frames: &mut FrameBuffer, dst: &mut Vec<u8>, binary| {
                frames.take(dst, binary, TcpTransport::TOO_LARGE).transpose().unwrap()
            };
            assert_eq!(take(&mut frames, &mut dst, true), Some(TP3_UNIX_FRAME_BINARY));
            assert_eq!(take(&mut frames, &mut dst, false), None);
            assert_eq!(dst, [42]);
            frames.append(&wire[split..]);
            assert_eq!(take(&mut frames, &mut dst, true), None);
            assert_eq!(dst, [42]);
            assert_eq!(take(&mut frames, &mut dst, false), Some(TP3_UNIX_FRAME_TEXT));
            assert_eq!(dst, b"ok");
            assert_eq!(take(&mut frames, &mut dst, true), Some(TP3_UNIX_FRAME_RAW_BIN));
            assert_eq!(take(&mut frames, &mut dst, true), None);
            assert_eq!(dst, [99]);
            assert_eq!(take(&mut frames, &mut dst, false), Some(TP3_UNIX_FRAME_CLOSE));
            assert!(dst.is_empty());
        }
    }

    #[test]
    fn oversize_headers_fail_before_payload_and_stay_buffered() {
        for kind in [TP3_UNIX_FRAME_BINARY, TP3_UNIX_FRAME_TEXT] {
            let mut frames = FrameBuffer::new();
            let mut dst = vec![1];
            frames.append(&[kind]);
            frames.append(&(TP3_UNIX_MAX_FRAME_BYTES as u32 + 1).to_le_bytes());
            let probe = frames.take(&mut dst, true, TcpTransport::TOO_LARGE);
            if kind == TP3_UNIX_FRAME_BINARY {
                assert!(matches!(probe, Some(Err(_))));
            } else {
                assert!(probe.is_none());
            }
            let err = frames.take(&mut dst, false, TcpTransport::TOO_LARGE).unwrap().unwrap_err();
            assert_eq!(err.to_string(), wire_error(TcpTransport::TOO_LARGE).to_string());
            assert_eq!(dst, [1]);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn the_socket_of_a_daemon_is_not_used_for_the_address_of_another_one() {
        let home = std::env::temp_dir().join(format!("hexu-ui-socket-in-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let sock = home.join("tp3.sock");
        std::fs::write(&sock, "").unwrap();
        assert_eq!(socket_in(&home, "ws://127.0.0.1:6767/ws"), None, "nobody tells whose it is");
        for (listen, url, is_same) in [
            ("127.0.0.1:6767", "ws://127.0.0.1:6767/ws", true),
            ("0.0.0.0:6767", "ws://localhost:6767", true),
            ("[::1]:6767", "ws://[::1]:6767/ws?x=1:2", true),
            ("127.0.0.1:6767", "ws://127.0.0.1:21234/ws", false),
            ("/run/paseo.sock", "ws://127.0.0.1:6767/ws", false),
        ] {
            std::fs::write(home.join("paseo.pid"), serde_json::json!({ "listen": listen }).to_string()).unwrap();
            let found = is_same.then(|| sock.to_str().unwrap().to_owned());
            assert_eq!(socket_in(&home, url), found, "{listen} for {url}");
        }
        std::fs::remove_file(&sock).unwrap();
        assert_eq!(socket_in(&home, "ws://127.0.0.1:6767/ws"), None, "the daemon has none");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn shm_spsc_ring_roundtrips_and_wraps_cleanly() {
        let path = std::env::temp_dir().join(format!("tp3-shm-unit-{}.shm", std::process::id()));
        let path = path.to_str().unwrap();
        let _ = std::fs::remove_file(path);
        let mut srv = ShmRegion::open_or_create(path, true).unwrap();
        let mut cli = ShmRegion::open_or_create(path, false).unwrap();

        // Write and read >1.5 MiB across the 1 MiB circular ring to verify wrap-around
        let chunk = vec![0xABu8; 4096];
        for i in 0..400u32 {
            assert!(srv.s2c_write(TP3_UNIX_FRAME_BINARY, &chunk));
            let (kind, got) = shm_ring_read(
                cli.s2c_data(),
                cli.atomic_u32(12),
                cli.atomic_u32(16),
            )
            .unwrap()
            .unwrap();
            assert_eq!(kind, TP3_UNIX_FRAME_BINARY);
            assert_eq!(got.len(), chunk.len(), "iter {i}");
            assert_eq!(got[0], 0xAB);
            assert_eq!(got[4095], 0xAB);
        }

        // Also test C2S direction
        assert!(cli.c2s_write(TP3_UNIX_FRAME_TEXT, b"{\"type\":\"hello\"}"));
        let (kind, got) = shm_ring_read(
            srv.c2s_data(),
            srv.atomic_u32(64),
            srv.atomic_u32(68),
        )
        .unwrap()
        .unwrap();
        assert_eq!(kind, TP3_UNIX_FRAME_TEXT);
        assert_eq!(got, b"{\"type\":\"hello\"}");

        drop(cli);
        drop(srv);
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn io_uring_eventfd_poll_wakes_immediately() {
        let Some(mut uring) = IoUringPoll::new() else {
            return; // Kernel/sandbox disallows io_uring_setup
        };
        let rx_fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        let stop_fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        assert!(rx_fd >= 0 && stop_fd >= 0);

        // Reuse the SAME persistent IoUringPoll across multiple wakeups (stop_fd stays armed)
        for iter in 0..8u64 {
            let one = 1u64;
            let written = unsafe { libc::write(rx_fd, (&one as *const u64).cast(), 8) };
            assert_eq!(written, 8);
            assert!(uring.poll_readable_or_stop(rx_fd, stop_fd), "wake {iter}");
            let mut val = 0u64;
            let read_n = unsafe { libc::read(rx_fd, (&mut val as *mut u64).cast(), 8) };
            assert_eq!(read_n, 8);
            assert_eq!(val, 1);
        }

        // Signaling stop_fd wakes immediately and returns false
        let one = 1u64;
        assert_eq!(unsafe { libc::write(stop_fd, (&one as *const u64).cast(), 8) }, 8);
        assert!(!uring.poll_readable_or_stop(rx_fd, stop_fd));

        unsafe {
            libc::close(rx_fd);
            libc::close(stop_fd);
        }
    }

    #[tokio::test]
    async fn live_cross_process_memfd_shm_io_uring_and_zstd_e2e() {
        let Ok(sock_path) = std::env::var("TP3_LIVE_UNIX_SOCK") else {
            return; // Run by the cross-process Node <-> Rust integration harness
        };
        let url = format!("tp3+unix://{sock_path}");
        let (mut sock, _) = DaemonSocket::connect(&url, None)
            .await
            .expect("connect tp3+unix");
        assert!(sock.is_unix_tp3());

        // 1. Send hello advertising TP3 + memfd SCM_RIGHTS + Zstd
        let hello = crate::protocol::build_hello_with_options(
            "rust-live-e2e",
            None,
            None,
            None,
            true,
        );
        sock.send(Message::Text(hello.to_string().into()))
            .await
            .expect("send hello");

        // 2. Receive server_info text frame strictly BEFORE SCM_RIGHTS fds
        let first = sock.next().await.expect("server_info frame").expect("ok");
        let Message::Text(info_txt) = first else {
            panic!("expected server_info text frame");
        };
        let info: serde_json::Value = serde_json::from_str(&info_txt).expect("valid server_info JSON");
        assert_eq!(info["message"]["payload"]["turbopaseoVersion"], 3);
        assert_eq!(info["message"]["payload"]["tp3Shm"]["fdPass"], true);

        // 3. Upgrade over SCM_RIGHTS to anonymous memfd + persistent io_uring eventfds
        sock.enable_turbopaseo(3);
        assert!(sock.upgrade_to_shm_fd().await, "SCM_RIGHTS memfd SHM upgrade must succeed");
        assert!(!sock.is_unix_tp3());

        // 4. Receive a medium (3 KiB) TP3 dict-Zstd WAN frame over memfd SHM via zero-alloc next_into()
        let mut rx_scratch = Vec::with_capacity(8192);
        let frame_msg = sock
            .next_into(&mut rx_scratch)
            .await
            .expect("zstd frame")
            .expect("ok");
        assert!(matches!(frame_msg, InboundMsg::ScratchBinary));
        assert_eq!(rx_scratch[0], crate::turbopaseo::TP_MAGIC);
        assert_ne!(rx_scratch[1] & 0x40, 0, "expected TP_FLAG_ZSTD on dict-Zstd WAN frame");

        let mut decoded = Vec::new();
        sock.decode_tp_frame(&rx_scratch, &mut decoded)
            .expect("Rust ruzstd FrameDecoder with TP3_ZSTD_DICT must decode Node dict-Zstd frame");
        assert!(!decoded.is_empty());

        // 5. Receive a TP3 DIFF_CHUNK + QUEUE_UPDATE + FS_FILE_UPDATE batch over SHM
        let diff_msg = sock
            .next_into(&mut rx_scratch)
            .await
            .expect("diff frame")
            .expect("ok");
        assert!(matches!(diff_msg, InboundMsg::ScratchBinary));
        decoded.clear();
        sock.decode_tp_frame(&rx_scratch, &mut decoded)
            .expect("decode DIFF_CHUNK");
        assert!(matches!(
            decoded.as_slice(),
            [TpInboundMessage::DiffChunk { path, done: true, .. }] if path == "src/main.rs"
        ));

        let q_msg = sock
            .next_into(&mut rx_scratch)
            .await
            .expect("queue frame")
            .expect("ok");
        assert!(matches!(q_msg, InboundMsg::ScratchBinary));
        decoded.clear();
        sock.decode_tp_frame(&rx_scratch, &mut decoded)
            .expect("decode QUEUE_UPDATE");
        assert!(matches!(decoded.as_slice(), [TpInboundMessage::QueueUpdate(_)]));

        let fs_msg = sock
            .next_into(&mut rx_scratch)
            .await
            .expect("fs frame")
            .expect("ok");
        assert!(matches!(fs_msg, InboundMsg::ScratchBinary));
        decoded.clear();
        sock.decode_tp_frame(&rx_scratch, &mut decoded)
            .expect("decode FS_FILE_UPDATE");
        assert!(matches!(
            decoded.as_slice(),
            [TpInboundMessage::GenericSession { msg_type, .. }] if msg_type == "fs.file.update"
        ));

        // 6. Send a TP3 C2S ping back over the SHM c2s ring and wait for pong
        let ping = sock.tp_mut().unwrap().encode_ping("live-ping-1", 12345);
        sock.send(Message::Binary(ping.into()))
            .await
            .expect("send ping over SHM");
        let pong_msg = sock.next().await.expect("pong frame").expect("ok");
        let Message::Binary(pong_bin) = pong_msg else {
            panic!("expected binary TP3 pong frame");
        };
        decoded.clear();
        sock.decode_tp_frame(&pong_bin, &mut decoded)
            .expect("decode pong");
        assert!(matches!(
            decoded.as_slice(),
            [TpInboundMessage::Pong { request_id, client_sent_at: 12345, .. }] if request_id.as_ref() == "live-ping-1"
        ));
    }
}
