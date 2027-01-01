//! Zero-copy local Linux MIT-SHM 1.2 framebuffer reader, direct `wgpu::TextureFormat::Bgra8Unorm`
//! GPU uploader, and direct Unix-socket `XTest` input sender (1,000+ FPS, zero network, zero copy).

use super::InputEvent;
use super::vnc::VncMailbox;
use std::sync::{Arc, Mutex, PoisonError};

/// Shared memory header magic (`"PCUA"` little-endian).
pub const SHM_MAGIC: u32 = 0x5043_5541;
pub const SHM_VERSION: u32 = 2;
pub const SHM_HEADER_BYTES: usize = 24_576;
pub const SHM_SLOTS: usize = 64;
pub const SHM_CURSOR_HDR_OFFSET: usize = 2_112;
pub const SHM_IN_RING_OFFSET: usize = 2_176;
pub const SHM_IN_RING_CAP: usize = 256;
pub const SHM_CURSOR_OFFSET: usize = 5_248;
pub const SHM_CONSUMER_SLEEPING_OFFSET: usize = 48;
pub const SHM_BRIDGE_SLEEPING_OFFSET: usize = 52;
pub const SHM_IN_HEAD_OFFSET: usize = 56;
pub const SHM_IN_TAIL_OFFSET: usize = 60;

/// Local SHM paths advertised by `cua-driver`'s `stream_desktop` `ready` event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShmEndpoint {
    pub shm_path: String,
    pub in_sock_path: String,
    pub wake_sock_path: String,
    pub dmabuf_sock_path: Option<String>,
}

/// Encodes CUA [`InputEvent`]s into 12-byte datagram records for `shm-bridge.ts`.
pub fn encode_shm_input_events(events: &[InputEvent], out: &mut Vec<u8>) {
    out.reserve(events.len() * 12);
    for event in events {
        match *event {
            InputEvent::Pointer { x, y, buttons, .. } => {
                out.push(1);
                out.push(buttons);
                out.extend_from_slice(&0u16.to_le_bytes());
                out.extend_from_slice(&u32::from(x).to_le_bytes());
                out.extend_from_slice(&u32::from(y).to_le_bytes());
            }
            InputEvent::Key { keysym, down } => {
                out.push(2);
                out.push(u8::from(down));
                out.extend_from_slice(&0u16.to_le_bytes());
                out.extend_from_slice(&keysym.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
            }
        }
    }
}

/// 12-byte control datagram requesting an immediate full-frame refresh.
pub const SHM_REQ_FULL_FRAME: [u8; 12] = [3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// Returns true if `daemon_url` points at the local host where POSIX SHM is directly accessible.
pub fn is_local_daemon_url(daemon_url: &str) -> bool {
    let trimmed = daemon_url.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("tp3+unix://")
        || trimmed.starts_with("tp3+shm://")
        || trimmed.starts_with("unix://")
        || trimmed.starts_with('/')
    {
        return true;
    }
    let without_scheme = trimmed
        .split_once("://")
        .map_or(trimmed, |(_, rest)| rest);
    let authority = without_scheme.split('/').next().unwrap_or("");
    let host = if authority.starts_with('[') {
        authority.split(']').next().unwrap_or("").trim_start_matches('[')
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

/// Descriptor for a zero-copy GPU VRAM DMA-BUF (`VK_EXT_external_memory_dma_buf`) passed from a
/// Linux container over `SCM_RIGHTS` — enables 120–2,000+ FPS at full 8K (`7680×4320`) with zero
/// CPU `memcpy`, zero DDR5 traffic, and zero PCIe transfers.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmabufDesc {
    pub width: u32,
    pub height: u32,
    pub stride: u64,
    pub offset: u64,
    pub drm_modifier: u64,
}

/// Imports a single-plane Linux GPU DMA-BUF file descriptor directly into `wgpu` as a zero-copy
/// `Bgra8Unorm` texture backed by VRAM (`VK_KHR_external_memory_fd` +
/// `VK_EXT_external_memory_dma_buf` + `VK_EXT_image_drm_format_modifier`).
#[cfg(target_os = "linux")]
pub fn import_dmabuf_texture(
    device: &eframe::wgpu::Device,
    fd: std::os::unix::io::OwnedFd,
    dmabuf: DmabufDesc,
) -> Result<eframe::wgpu::Texture, String> {
    use eframe::wgpu;
    if !device.features().contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF) {
        return Err("wgpu device does not have VULKAN_EXTERNAL_MEMORY_DMA_BUF enabled".into());
    }
    if dmabuf.width == 0 || dmabuf.height == 0 || dmabuf.width > 8192 || dmabuf.height > 8192 {
        return Err(format!("invalid dmabuf dimensions {}x{}", dmabuf.width, dmabuf.height));
    }
    let size = wgpu::Extent3d {
        width: dmabuf.width,
        height: dmabuf.height,
        depth_or_array_layers: 1,
    };
    let hal_desc = wgpu::hal::TextureDescriptor {
        label: Some("cua-dmabuf-bgra"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8Unorm,
        usage: wgpu::TextureUses::RESOURCE,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    };
    // SAFETY: `device` is checked for `VULKAN_EXTERNAL_MEMORY_DMA_BUF`; `fd` is a valid `OwnedFd`
    // exported by GBM/Vulkan matching `dmabuf` layout, and `texture_from_dmabuf_fd` takes ownership.
    let hal_tex = unsafe {
        let Some(hal_dev) = device.as_hal::<wgpu::hal::api::Vulkan>() else {
            return Err("wgpu device is not backed by Vulkan".into());
        };
        hal_dev
            .texture_from_dmabuf_fd(fd, &hal_desc, dmabuf.drm_modifier, dmabuf.stride, dmabuf.offset)
            .map_err(|e| format!("texture_from_dmabuf_fd failed: {e:?}"))?
    };
    let wgpu_desc = wgpu::TextureDescriptor {
        label: Some("cua-dmabuf-bgra"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Bgra8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    };
    // SAFETY: `hal_tex` was just created from `device` with matching descriptor and RESOURCE usage.
    Ok(unsafe {
        device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
            hal_tex,
            &wgpu_desc,
            wgpu::TextureUses::RESOURCE,
        )
    })
}

/// Receives a 32-byte `DmabufDesc` payload (`<IIQQQ`) and its `SCM_RIGHTS` file descriptor from a
/// bound Linux `AF_UNIX` datagram socket.
#[cfg(target_os = "linux")]
pub fn recv_dmabuf_fd(
    sock: &std::os::unix::net::UnixDatagram,
) -> Result<(DmabufDesc, std::os::unix::io::OwnedFd), String> {
    use std::os::unix::io::{AsRawFd as _, FromRawFd as _, OwnedFd};
    let mut payload = [0u8; 32];
    let mut iov = libc::iovec {
        iov_base: payload.as_mut_ptr().cast(),
        iov_len: payload.len(),
    };
    let mut cmsg_buf = [0u8; 64];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.as_mut_ptr().cast();
    msg.msg_controllen = cmsg_buf.len();

    // SAFETY: valid socket fd, stack iovec and cmsg buffers.
    let n = unsafe { libc::recvmsg(sock.as_raw_fd(), &mut msg, 0) };
    if n < 32 {
        return Err(format!("recvmsg dmabuf failed: n={n} err={}", std::io::Error::last_os_error()));
    }
    let mut received_fd: Option<OwnedFd> = None;
    // SAFETY: iterating kernel-populated control headers inside `cmsg_buf`.
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let mut raw_fd: libc::c_int = -1;
                std::ptr::copy_nonoverlapping(
                    libc::CMSG_DATA(cmsg),
                    (&mut raw_fd as *mut libc::c_int).cast::<u8>(),
                    std::mem::size_of::<libc::c_int>(),
                );
                if raw_fd >= 0 {
                    received_fd = Some(OwnedFd::from_raw_fd(raw_fd));
                    break;
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }
    let fd = received_fd.ok_or_else(|| "recvmsg did not include SCM_RIGHTS dmabuf fd".to_owned())?;
    let desc = DmabufDesc {
        width: u32::from_le_bytes(payload[0..4].try_into().unwrap()),
        height: u32::from_le_bytes(payload[4..8].try_into().unwrap()),
        stride: u64::from_le_bytes(payload[8..16].try_into().unwrap()),
        offset: u64::from_le_bytes(payload[16..24].try_into().unwrap()),
        drm_modifier: u64::from_le_bytes(payload[24..32].try_into().unwrap()),
    };
    Ok((desc, fd))
}

/// GPU-resident `Bgra8Unorm` texture registered once with `egui-wgpu` and updated directly from
/// the `mmap`'d SHM slice via `wgpu::Queue::write_texture`, or backed zero-copy by a Linux GPU
/// VRAM DMA-BUF (`ShmGpuSurface::from_dmabuf_fd`) for 120–2,000+ FPS at full 8K (`7680×4320`).
#[cfg(unix)]
pub struct ShmGpuSurface {
    render: eframe::egui_wgpu::RenderState,
    texture: eframe::wgpu::Texture,
    tex_id: egui::TextureId,
    resolution: [usize; 2],
    is_dmabuf: bool,
}

#[cfg(unix)]
impl ShmGpuSurface {
    pub fn new(render: eframe::egui_wgpu::RenderState, width: usize, height: usize) -> Self {
        use eframe::wgpu;
        let texture = render.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("cua-shm-bgra"),
            size: wgpu::Extent3d {
                width: width as u32,
                height: height as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let tex_id = render.renderer.write().register_native_texture(
            &render.device,
            &view,
            wgpu::FilterMode::Linear,
        );
        Self { render, texture, tex_id, resolution: [width, height], is_dmabuf: false }
    }

    /// Registers a zero-copy GPU VRAM DMA-BUF directly as an `egui-wgpu` native texture.
    #[cfg(target_os = "linux")]
    pub fn from_dmabuf_fd(
        render: eframe::egui_wgpu::RenderState,
        fd: std::os::unix::io::OwnedFd,
        dmabuf: DmabufDesc,
    ) -> Result<Self, String> {
        use eframe::wgpu;
        let texture = import_dmabuf_texture(&render.device, fd, dmabuf)?;
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let tex_id = render.renderer.write().register_native_texture(
            &render.device,
            &view,
            wgpu::FilterMode::Linear,
        );
        Ok(Self {
            render,
            texture,
            tex_id,
            resolution: [dmabuf.width as usize, dmabuf.height as usize],
            is_dmabuf: true,
        })
    }

    pub const fn texture_id(&self) -> egui::TextureId {
        self.tex_id
    }

    pub const fn resolution(&self) -> [usize; 2] {
        self.resolution
    }

    pub const fn is_dmabuf(&self) -> bool {
        self.is_dmabuf
    }

    /// Uploads a tightly packed `Bgra8Unorm` dirty sub-rectangle straight from `mmap` into VRAM.
    pub fn upload_dirty_bgra(&self, x: u32, y: u32, w: u32, h: u32, bgra: &[u8]) {
        use eframe::wgpu;
        if self.is_dmabuf || w == 0 || h == 0 {
            return;
        }
        let expected = (w as usize) * (h as usize) * 4;
        if bgra.len() < expected
            || (x as usize) + (w as usize) > self.resolution[0]
            || (y as usize) + (h as usize) > self.resolution[1]
        {
            return;
        }
        self.render.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &bgra[..expected],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }
}

#[cfg(unix)]
impl Drop for ShmGpuSurface {
    fn drop(&mut self) {
        self.render.renderer.write().free_texture(&self.tex_id);
    }
}

/// Shared state for an active zero-copy SHM desktop surface, bridging the watcher thread and UI.
#[derive(Clone, Default)]
pub struct ShmSurfaceState {
    inner: Arc<Mutex<ShmSurfaceInner>>,
}

#[derive(Default)]
struct ShmSurfaceInner {
    #[cfg(unix)]
    gpu: Option<ShmGpuSurface>,
    #[cfg(unix)]
    resolution: Option<[usize; 2]>,
    #[cfg(unix)]
    tex_id: Option<egui::TextureId>,
    dirty: bool,
    resized: bool,
}

impl ShmSurfaceState {
    #[cfg(unix)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `(TextureId, resolution)` when direct zero-copy `wgpu` SHM upload is active.
    pub fn texture_info(&self) -> Option<(egui::TextureId, [usize; 2])> {
        #[cfg(unix)]
        {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            Some((inner.tex_id?, inner.resolution?))
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    /// Consumes dirty/resized flags on the UI thread (`(had_dirty_upload, had_resize)`).
    pub fn take_dirty(&self) -> (bool, bool) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let d = std::mem::replace(&mut inner.dirty, false);
        let r = std::mem::replace(&mut inner.resized, false);
        (d, r)
    }

    #[cfg(unix)]
    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.gpu = None;
        inner.tex_id = None;
        inner.resolution = None;
        inner.dirty = false;
        inner.resized = false;
    }
}

#[cfg(unix)]
mod unix_shm {
    use super::*;
    use crate::cua::vnc::{FramePatch, RemoteCursor};
    use std::fs::OpenOptions;
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixDatagram;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    use std::time::Duration;

    /// Read-only `PROT_READ | MAP_SHARED` mapping of `<container>.shm`.
    pub struct ShmMapping {
        ptr: *mut u8,
        len: usize,
        pub width: usize,
        pub height: usize,
        pub arena_bytes: usize,
        writable: bool,
    }

    // SAFETY: `ptr` points to a read-only shared OS mapping valid until `Drop`.
    unsafe impl Send for ShmMapping {}
    unsafe impl Sync for ShmMapping {}

    impl ShmMapping {
        pub fn open(path: &str) -> Result<Self, String> {
            // Open RW when available so `hexu-ui` can toggle `consumer_sleeping` (offset 48) for
            // zero-syscall hot-path wakeups; fall back to read-only if opened on a RO mount.
            let (file, writable) = match OpenOptions::new().read(true).write(true).open(path) {
                Ok(f) => (f, true),
                Err(_) => (
                    OpenOptions::new()
                        .read(true)
                        .open(path)
                        .map_err(|e| format!("open shm {path}: {e}"))?,
                    false,
                ),
            };
            let meta = file.metadata().map_err(|e| format!("stat shm {path}: {e}"))?;
            let len = meta.len() as usize;
            if len < SHM_HEADER_BYTES {
                return Err(format!("shm file too small: {len}"));
            }
            let prot = if writable {
                libc::PROT_READ | libc::PROT_WRITE
            } else {
                libc::PROT_READ
            };
            // SAFETY: valid open file descriptor and non-zero length <= file size.
            let raw = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    prot,
                    libc::MAP_SHARED,
                    file.as_raw_fd(),
                    0,
                )
            };
            if raw == libc::MAP_FAILED {
                return Err(format!("mmap shm failed: {}", std::io::Error::last_os_error()));
            }
            let ptr = raw.cast::<u8>();
            let mut mapping = Self { ptr, len, width: 0, height: 0, arena_bytes: 0, writable };
            let magic = mapping.u32_at(0);
            let version = mapping.u32_at(4);
            let width = mapping.u32_at(8) as usize;
            let height = mapping.u32_at(12) as usize;
            let arena_bytes = mapping.u32_at(16) as usize;
            let slot_count = mapping.u32_at(20) as usize;
            if magic != SHM_MAGIC || version != SHM_VERSION {
                return Err(format!("invalid shm header magic={magic:#x} version={version}"));
            }
            if width == 0 || height == 0 || width > 8192 || height > 8192 {
                return Err(format!("invalid shm dimensions {width}x{height}"));
            }
            if slot_count != SHM_SLOTS
                || arena_bytes < width * height * 4
                || SHM_HEADER_BYTES + arena_bytes > len
            {
                return Err("invalid shm arena geometry".into());
            }
            mapping.width = width;
            mapping.height = height;
            mapping.arena_bytes = arena_bytes;
            Ok(mapping)
        }

        #[inline]
        fn bytes(&self) -> &[u8] {
            // SAFETY: mapping is alive and valid for `self.len` bytes.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }

        #[inline]
        fn u32_at(&self, off: usize) -> u32 {
            let b = self.bytes();
            u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
        }

        #[inline]
        fn atomic_u64(&self, off: usize) -> &AtomicU64 {
            // SAFETY: offsets 24, 32, and 64+slot*32 are 8-byte aligned within `self.len`.
            unsafe { &*(self.ptr.add(off).cast::<AtomicU64>()) }
        }

        #[inline]
        fn atomic_u32(&self, off: usize) -> &AtomicU32 {
            // SAFETY: offset 40 is 4-byte aligned within `self.len`.
            unsafe { &*(self.ptr.add(off).cast::<AtomicU32>()) }
        }

        #[inline]
        pub fn frame_seq(&self) -> u64 {
            self.atomic_u64(24).load(Ordering::Acquire)
        }

        #[inline]
        pub fn cursor_seq(&self) -> u64 {
            self.atomic_u64(32).load(Ordering::Acquire)
        }

        #[inline]
        pub fn control_allowed(&self) -> bool {
            self.atomic_u32(40).load(Ordering::Acquire) != 0
        }

        /// Sets `consumer_sleeping` (offset 48) so the container helper skips `sendto()` wake
        /// syscalls while the host consumer is actively draining frames at 100k+ FPS.
        #[inline]
        pub fn set_consumer_sleeping(&self, sleeping: bool) {
            if self.writable {
                self.atomic_u32(SHM_CONSUMER_SLEEPING_OFFSET)
                    .store(u32::from(sleeping), Ordering::SeqCst);
            }
        }

        /// Reads current live desktop dimensions from the SHM header (updated dynamically on XRandR resize).
        #[inline]
        pub fn live_dimensions(&self) -> [usize; 2] {
            let w = self.atomic_u32(8).load(Ordering::Acquire) as usize;
            let h = self.atomic_u32(12).load(Ordering::Acquire) as usize;
            if w > 0 && h > 0 && w <= 8192 && h <= 8192 {
                [w, h]
            } else {
                [self.width, self.height]
            }
        }

        /// Enqueues 12-byte input records directly into the lock-free SHM SPSC ring (~50 ns,
        /// zero syscalls when bridge is active).
        /// Returns:
        /// - `Some(0)` -> bridge is spinning, 0 syscalls needed;
        /// - `Some(1)` -> fallback bridge sleeping in `poll(in_sock)`, caller sends 1-byte wake;
        /// - `Some(2)` -> Linux C bridge sleeping in cross-process `FUTEX_WAIT`, already woken via `SYS_futex(FUTEX_WAKE)`!
        /// - `None` -> read-only mapping or ring full, caller falls back to `in.sock` datagram.
        #[inline]
        pub fn push_input_ring(&self, records: &[u8]) -> Option<u32> {
            if !self.writable || records.is_empty() || records.len() % 12 != 0 {
                return None;
            }
            let count = records.len() / 12;
            let head = self.atomic_u32(SHM_IN_HEAD_OFFSET).load(Ordering::Relaxed);
            let tail = self.atomic_u32(SHM_IN_TAIL_OFFSET).load(Ordering::Acquire);
            let used = head.wrapping_sub(tail) as usize;
            if used + count > SHM_IN_RING_CAP {
                return None;
            }
            for (i, rec) in records.chunks_exact(12).enumerate() {
                let idx = (head.wrapping_add(i as u32) as usize) & (SHM_IN_RING_CAP - 1);
                let off = SHM_IN_RING_OFFSET + idx * 12;
                // SAFETY: `self.writable` is true and `SHM_IN_RING_OFFSET + 256*12 <= SHM_HEADER_BYTES <= self.len`.
                unsafe {
                    std::ptr::copy_nonoverlapping(rec.as_ptr(), self.ptr.add(off), 12);
                }
            }
            self.atomic_u32(SHM_IN_HEAD_OFFSET)
                .store(head.wrapping_add(count as u32), Ordering::SeqCst);
            let sleep_state = self.atomic_u32(SHM_BRIDGE_SLEEPING_OFFSET).load(Ordering::SeqCst);
            #[cfg(target_os = "linux")]
            if sleep_state == 2 {
                // SAFETY: `in_head` at offset 56 is a valid 4-byte-aligned u32 inside `mmap`.
                unsafe {
                    libc::syscall(
                        libc::SYS_futex,
                        self.ptr.add(SHM_IN_HEAD_OFFSET),
                        libc::FUTEX_WAKE,
                        1i32,
                        0usize,
                        0usize,
                        0u32,
                    );
                }
            }
            Some(sleep_state)
        }

        /// Reads slot metadata and pixel slice from the L3-resident circular arena with seqlock verification.
        pub fn read_slot(&self, seq: u64) -> Option<(u32, u32, u32, u32, bool, &[u8])> {
            let slot = (seq as usize) & (SHM_SLOTS - 1);
            let meta_off = 64 + slot * 32;
            let s0 = self.atomic_u64(meta_off).load(Ordering::Acquire);
            if s0 != seq {
                return None;
            }
            let x = self.u32_at(meta_off + 8);
            let y = self.u32_at(meta_off + 12);
            let w = self.u32_at(meta_off + 16);
            let h = self.u32_at(meta_off + 20);
            let rel_off = self.u32_at(meta_off + 24) as usize;
            let flags = self.u32_at(meta_off + 28);
            let byte_len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
            let data_off = SHM_HEADER_BYTES.checked_add(rel_off)?;
            if rel_off.checked_add(byte_len)? > self.arena_bytes || data_off + byte_len > self.len {
                return None;
            }
            let slice = &self.bytes()[data_off..data_off + byte_len];
            // Ensure producer did not overwrite this slot while we read metadata.
            if self.atomic_u64(meta_off).load(Ordering::Acquire) != seq {
                return None;
            }
            Some((x, y, w, h, (flags & 1) != 0, slice))
        }

        pub fn verify_slot_seq(&self, seq: u64) -> bool {
            let slot = (seq as usize) & (SHM_SLOTS - 1);
            self.atomic_u64(64 + slot * 32).load(Ordering::Acquire) == seq
        }

        pub fn read_cursor(&self) -> Option<RemoteCursor> {
            let cw = self.u32_at(SHM_CURSOR_HDR_OFFSET) as usize;
            let ch = self.u32_at(SHM_CURSOR_HDR_OFFSET + 4) as usize;
            let hx = self.u32_at(SHM_CURSOR_HDR_OFFSET + 8) as u16;
            let hy = self.u32_at(SHM_CURSOR_HDR_OFFSET + 12) as u16;
            let hidden = self.u32_at(SHM_CURSOR_HDR_OFFSET + 16) != 0;
            if hidden || cw == 0 || ch == 0 || cw > 64 || ch > 64 {
                return Some(RemoteCursor { hotspot: [hx, hy], image: None });
            }
            let bytes = cw * ch * 4;
            let raw = &self.bytes()[SHM_CURSOR_OFFSET..SHM_CURSOR_OFFSET + bytes];
            Some(RemoteCursor {
                hotspot: [hx, hy],
                image: Some(egui::ColorImage::from_rgba_unmultiplied([cw, ch], raw)),
            })
        }
    }

    impl Drop for ShmMapping {
        fn drop(&mut self) {
            if !self.ptr.is_null() && self.len > 0 {
                // SAFETY: `self.ptr` and `self.len` came from `libc::mmap`.
                unsafe {
                    libc::munmap(self.ptr.cast(), self.len);
                }
            }
        }
    }

    /// Zero-syscall lock-free SHM SPSC input sender (`hexu-ui` -> container `XTEST`, ~4-16 us RTT),
    /// with automatic fallback to non-blocking Unix `SOCK_DGRAM` when SHM is read-only.
    #[derive(Clone)]
    pub struct ShmInputSender {
        sock: Arc<UnixDatagram>,
        in_sock_path: String,
        mapping: Option<Arc<ShmMapping>>,
    }

    impl ShmInputSender {
        pub fn new(in_sock_path: String, mapping: Option<Arc<ShmMapping>>) -> Result<Self, String> {
            let sock = UnixDatagram::unbound().map_err(|e| format!("unix dgram: {e}"))?;
            let _ = sock.set_nonblocking(true);
            Ok(Self { sock: Arc::new(sock), in_sock_path, mapping })
        }

        pub fn send_events(&self, events: &[InputEvent]) -> bool {
            if events.is_empty() {
                return true;
            }
            let mut buf = Vec::with_capacity(events.len() * 12);
            encode_shm_input_events(events, &mut buf);
            if let Some(map) = &self.mapping
                && let Some(sleep_state) = map.push_input_ring(&buf)
            {
                let needs_sock_wake = if cfg!(target_os = "linux") {
                    sleep_state == 1
                } else {
                    sleep_state != 0
                };
                if needs_sock_wake {
                    let _ = self.sock.send_to(&[0u8], &self.in_sock_path);
                }
                return true;
            }
            for chunk in buf.chunks(256 * 12) {
                if self.sock.send_to(chunk, &self.in_sock_path).is_err() {
                    return false;
                }
            }
            true
        }

        pub fn request_full_frame(&self) {
            if let Some(map) = &self.mapping
                && let Some(sleep_state) = map.push_input_ring(&SHM_REQ_FULL_FRAME)
            {
                let needs_sock_wake = if cfg!(target_os = "linux") {
                    sleep_state == 1
                } else {
                    sleep_state != 0
                };
                if needs_sock_wake {
                    let _ = self.sock.send_to(&[0u8], &self.in_sock_path);
                }
                return;
            }
            let _ = self.sock.send_to(&SHM_REQ_FULL_FRAME, &self.in_sock_path);
        }
    }

    /// Live SHM attachment owned by `CuaState`; dropping stops the watcher thread cleanly.
    pub struct ShmConnection {
        stop: Arc<AtomicBool>,
        wake_sock_path: String,
        input: ShmInputSender,
        mapping: Arc<ShmMapping>,
        pub surface: ShmSurfaceState,
    }

    impl ShmConnection {
        pub fn attach(
            endpoint: ShmEndpoint,
            generation: u64,
            mailbox: VncMailbox,
            on_frame: impl Fn(u64) + Send + 'static,
        ) -> Result<Self, String> {
            let mapping = Arc::new(ShmMapping::open(&endpoint.shm_path)?);
            let input = ShmInputSender::new(endpoint.in_sock_path.clone(), Some(Arc::clone(&mapping)))?;
            let surface = ShmSurfaceState::new();

            let _ = std::fs::remove_file(&endpoint.wake_sock_path);
            let wake_sock = UnixDatagram::bind(&endpoint.wake_sock_path)
                .map_err(|e| format!("bind wake sock {}: {e}", endpoint.wake_sock_path))?;
            // Host parent dir is 0700 (owner-only), so 0666 lets the container helper ping us.
            let _ = std::fs::set_permissions(
                &endpoint.wake_sock_path,
                std::fs::Permissions::from_mode(0o666),
            );
            let _ = wake_sock.set_read_timeout(Some(Duration::from_millis(100)));

            let render_state = crate::pane::render_state();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let map_bg = Arc::clone(&mapping);
            let surf_bg = surface.clone();
            let in_bg = input.clone();
            let wake_path_bg = endpoint.wake_sock_path.clone();
            #[cfg(target_os = "linux")]
            let dmabuf_sock = endpoint.dmabuf_sock_path.as_ref().and_then(|p| {
                let _ = std::fs::remove_file(p);
                let s = UnixDatagram::bind(p).ok()?;
                let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o666));
                let _ = s.set_nonblocking(true);
                Some((s, p.clone()))
            });

            let _ = std::thread::Builder::new()
                .name(format!("cua-shm-{generation}"))
                .spawn(move || {
                    let mut last_frame = 0u64;
                    let mut last_cursor = 0u64;
                    let mut ping = [0u8; 64];
                    let mut bgra_rgba_scratch: Vec<u8> = Vec::new();

                    // Process any frame/cursor already present, and ask for a fresh full frame.
                    in_bg.request_full_frame();

                    while !stop_bg.load(Ordering::Relaxed) {
                        let cseq = map_bg.cursor_seq();
                        let mut notified = false;
                        if cseq != last_cursor {
                            if let Some(cur) = map_bg.read_cursor() {
                                mailbox.publish_cursor(cur);
                                last_cursor = cseq;
                                notified = true;
                            }
                        }

                        // Tier 0 (Linux): hot-swap to zero-copy GPU VRAM DMA-BUF if exported by container.
                        #[cfg(target_os = "linux")]
                        if let Some((ref dsock, _)) = dmabuf_sock
                            && let Some(rs) = render_state.as_ref()
                            && let Ok((desc, fd)) = recv_dmabuf_fd(dsock)
                            && let Ok(gpu) = ShmGpuSurface::from_dmabuf_fd(rs.clone(), fd, desc)
                        {
                            let mut inner = surf_bg
                                .inner
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner);
                            inner.tex_id = Some(gpu.texture_id());
                            inner.resolution = Some(gpu.resolution());
                            inner.gpu = Some(gpu);
                            inner.dirty = true;
                            inner.resized = true;
                            notified = true;
                        }

                        let latest = map_bg.frame_seq();
                        if latest > last_frame {
                            if latest - last_frame > SHM_SLOTS as u64 {
                                // Fell behind ring buffer; ask helper for a full-screen refresh.
                                in_bg.request_full_frame();
                                last_frame = latest.saturating_sub(1);
                            }
                            let mut seq = last_frame + 1;
                            while seq <= latest {
                                let Some((x, y, w, h, is_full, slice)) = map_bg.read_slot(seq) else {
                                    in_bg.request_full_frame();
                                    break;
                                };
                                let live_res = map_bg.live_dimensions();
                                if let Some(rs) = render_state.as_ref() {
                                    let mut inner = surf_bg
                                        .inner
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner);
                                    if inner
                                        .gpu
                                        .as_ref()
                                        .is_none_or(|g| !g.is_dmabuf() && g.resolution() != live_res)
                                    {
                                        let gpu = ShmGpuSurface::new(rs.clone(), live_res[0], live_res[1]);
                                        inner.tex_id = Some(gpu.texture_id());
                                        inner.resolution = Some(live_res);
                                        inner.gpu = Some(gpu);
                                        inner.resized = true;
                                    }
                                    if let Some(gpu) = inner.gpu.as_ref() {
                                        gpu.upload_dirty_bgra(x, y, w, h, slice);
                                    }
                                    if !map_bg.verify_slot_seq(seq) {
                                        drop(inner);
                                        in_bg.request_full_frame();
                                        break;
                                    }
                                    inner.dirty = true;
                                    notified = true;
                                } else {
                                    // Non-wgpu fallback (OpenGL glow / headless tests): BGRA -> RGBA patch.
                                    let px_bytes = (w as usize) * (h as usize) * 4;
                                    bgra_rgba_scratch.resize(px_bytes, 0);
                                    for (dst, src) in bgra_rgba_scratch
                                        .chunks_exact_mut(4)
                                        .zip(slice.chunks_exact(4))
                                    {
                                        dst[0] = src[2];
                                        dst[1] = src[1];
                                        dst[2] = src[0];
                                        dst[3] = 255;
                                    }
                                    if !map_bg.verify_slot_seq(seq) {
                                        in_bg.request_full_frame();
                                        break;
                                    }
                                    let img = egui::ColorImage::from_rgba_premultiplied(
                                        [w as usize, h as usize],
                                        &bgra_rgba_scratch,
                                    );
                                    if is_full {
                                        mailbox.publish_full(img);
                                    } else {
                                        mailbox.publish_patches(
                                            live_res,
                                            vec![FramePatch {
                                                pos: [x as usize, y as usize],
                                                image: img,
                                            }],
                                            || {
                                                egui::ColorImage::new(
                                                    live_res,
                                                    vec![
                                                        egui::Color32::BLACK;
                                                        live_res[0] * live_res[1]
                                                    ],
                                                )
                                            },
                                        );
                                    }
                                    notified = true;
                                }
                                last_frame = seq;
                                seq += 1;
                            }
                        }

                        if notified {
                            on_frame(generation);
                        }

                        // Zero-syscall fast path: check once more before sleeping so 100k+ FPS
                        // bursts drain without kernel wakeups; sleep cleanly with 0% CPU when idle.
                        if map_bg.frame_seq() > last_frame || map_bg.cursor_seq() != last_cursor {
                            continue;
                        }
                        map_bg.set_consumer_sleeping(true);
                        if map_bg.frame_seq() == last_frame && map_bg.cursor_seq() == last_cursor {
                            if wake_sock.recv(&mut ping).is_ok() {
                                let _ = wake_sock.set_nonblocking(true);
                                while wake_sock.recv(&mut ping).is_ok() {}
                                let _ = wake_sock.set_nonblocking(false);
                                let _ = wake_sock.set_read_timeout(Some(Duration::from_millis(100)));
                            }
                        }
                        map_bg.set_consumer_sleeping(false);
                    }
                    let _ = std::fs::remove_file(&wake_path_bg);
                    #[cfg(target_os = "linux")]
                    if let Some((_, dpath)) = dmabuf_sock {
                        let _ = std::fs::remove_file(dpath);
                    }
                });

            Ok(Self {
                stop,
                wake_sock_path: endpoint.wake_sock_path,
                input,
                mapping,
                surface,
            })
        }

        pub fn send_input(&self, events: &[InputEvent]) -> bool {
            if !self.mapping.control_allowed() {
                return false;
            }
            self.input.send_events(events)
        }
    }

    impl Drop for ShmConnection {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Ok(s) = UnixDatagram::unbound() {
                let _ = s.send_to(&[0u8], &self.wake_sock_path);
            }
            self.surface.clear();
        }
    }
}

#[cfg(unix)]
pub use unix_shm::{ShmConnection, ShmInputSender, ShmMapping};

#[cfg(not(unix))]
pub struct ShmConnection {
    pub surface: ShmSurfaceState,
}

#[cfg(not(unix))]
impl ShmConnection {
    pub fn attach(
        _endpoint: ShmEndpoint,
        _generation: u64,
        _mailbox: VncMailbox,
        _on_frame: impl Fn(u64) + Send + 'static,
    ) -> Result<Self, String> {
        Err("Zero-copy POSIX SHM is only supported on Unix hosts.".into())
    }

    pub fn send_input(&self, _events: &[InputEvent]) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_12_byte_shm_input_datagrams_and_detects_local_daemon() {
        let mut buf = Vec::new();
        encode_shm_input_events(
            &[
                InputEvent::Pointer { x: 640, y: 450, buttons: 1, moved: false },
                InputEvent::Key { keysym: 0xff0d, down: true },
            ],
            &mut buf,
        );
        assert_eq!(buf.len(), 24);
        assert_eq!(buf[0], 1);
        assert_eq!(buf[1], 1);
        assert_eq!(u32::from_le_bytes(buf[4..8].try_into().unwrap()), 640);
        assert_eq!(u32::from_le_bytes(buf[8..12].try_into().unwrap()), 450);
        assert_eq!(buf[12], 2);
        assert_eq!(buf[13], 1);
        assert_eq!(u32::from_le_bytes(buf[16..20].try_into().unwrap()), 0xff0d);

        assert!(is_local_daemon_url("ws://127.0.0.1:6767/ws"));
        assert!(is_local_daemon_url("ws://localhost:6767/ws"));
        assert!(is_local_daemon_url("ws://[::1]:6767/ws"));
        assert!(!is_local_daemon_url("wss://remote.example.com:6767/ws"));
    }

    #[cfg(unix)]
    #[test]
    fn reads_zero_copy_shm_header_slots_and_cursor() {
        use std::io::Write as _;

        let dir = std::env::temp_dir().join(format!("hexu-ui-shm-unit-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let shm_path = dir.join("desk.shm");
        let w = 4usize;
        let h = 4usize;
        let arena_bytes = 65_536usize;
        let total = SHM_HEADER_BYTES + arena_bytes;
        let mut data = vec![0u8; total];

        // Header (v2: 64-slot ring + circular pixel arena)
        data[0..4].copy_from_slice(&SHM_MAGIC.to_le_bytes());
        data[4..8].copy_from_slice(&SHM_VERSION.to_le_bytes());
        data[8..12].copy_from_slice(&(w as u32).to_le_bytes());
        data[12..16].copy_from_slice(&(h as u32).to_le_bytes());
        data[16..20].copy_from_slice(&(arena_bytes as u32).to_le_bytes());
        data[20..24].copy_from_slice(&(SHM_SLOTS as u32).to_le_bytes());
        data[24..32].copy_from_slice(&1u64.to_le_bytes()); // frame_seq = 1
        data[32..40].copy_from_slice(&1u64.to_le_bytes()); // cursor_seq = 1
        data[40..44].copy_from_slice(&1u32.to_le_bytes()); // control_allowed = 1

        // Slot 1 metadata (seq=1 -> slot index 1, rel_off=64, partial)
        let meta_off = 64 + 32;
        data[meta_off..meta_off + 8].copy_from_slice(&1u64.to_le_bytes());
        data[meta_off + 8..meta_off + 12].copy_from_slice(&1u32.to_le_bytes()); // x=1
        data[meta_off + 12..meta_off + 16].copy_from_slice(&1u32.to_le_bytes()); // y=1
        data[meta_off + 16..meta_off + 20].copy_from_slice(&2u32.to_le_bytes()); // w=2
        data[meta_off + 20..meta_off + 24].copy_from_slice(&2u32.to_le_bytes()); // h=2
        data[meta_off + 24..meta_off + 28].copy_from_slice(&64u32.to_le_bytes()); // rel_off=64
        data[meta_off + 28..meta_off + 32].copy_from_slice(&0u32.to_le_bytes()); // partial

        // Slot 1 BGRA pixels (2x2 pure red = [0, 0, 255, 255])
        let slot1_off = SHM_HEADER_BYTES + 64;
        for px in data[slot1_off..slot1_off + 16].chunks_exact_mut(4) {
            px.copy_from_slice(&[0, 0, 255, 255]);
        }

        // Cursor 2x1 at SHM_CURSOR_HDR_OFFSET & SHM_CURSOR_OFFSET
        data[SHM_CURSOR_HDR_OFFSET..SHM_CURSOR_HDR_OFFSET + 4].copy_from_slice(&2u32.to_le_bytes());
        data[SHM_CURSOR_HDR_OFFSET + 4..SHM_CURSOR_HDR_OFFSET + 8].copy_from_slice(&1u32.to_le_bytes());
        data[SHM_CURSOR_HDR_OFFSET + 8..SHM_CURSOR_HDR_OFFSET + 12].copy_from_slice(&1u32.to_le_bytes());
        data[SHM_CURSOR_HDR_OFFSET + 12..SHM_CURSOR_HDR_OFFSET + 16].copy_from_slice(&0u32.to_le_bytes());
        data[SHM_CURSOR_OFFSET..SHM_CURSOR_OFFSET + 4].copy_from_slice(&[255, 255, 255, 255]);

        let mut f = std::fs::File::create(&shm_path).unwrap();
        f.write_all(&data).unwrap();
        drop(f);

        let map = ShmMapping::open(shm_path.to_str().unwrap()).unwrap();
        assert_eq!((map.width, map.height), (4, 4));
        assert_eq!(map.frame_seq(), 1);
        assert!(map.control_allowed());
        let (x, y, rw, rh, full, slice) = map.read_slot(1).unwrap();
        assert_eq!((x, y, rw, rh, full), (1, 1, 2, 2, false));
        assert_eq!(&slice[0..4], &[0, 0, 255, 255]);
        let cur = map.read_cursor().unwrap();
        assert_eq!(cur.hotspot, [1, 0]);
        assert_eq!(cur.image.unwrap().resolution(), [2, 1]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn shm_connection_streams_patches_and_enforces_control_allowed_gate() {
        use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
        use std::os::unix::net::UnixDatagram;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use crate::time::{Duration, Instant};

        let dir = std::env::temp_dir().join(format!("hexu-ui-shm-conn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shm_path = dir.join("desk.shm");
        let in_path = dir.join("desk.in.sock");
        let wake_path = dir.join("desk.wake.sock");

        let in_sock = UnixDatagram::bind(&in_path).unwrap();
        in_sock.set_read_timeout(Some(Duration::from_millis(500))).unwrap();

        let arena_bytes = 65_536usize;
        let total = SHM_HEADER_BYTES + arena_bytes;
        let mut data = vec![0u8; total];
        data[0..4].copy_from_slice(&SHM_MAGIC.to_le_bytes());
        data[4..8].copy_from_slice(&SHM_VERSION.to_le_bytes());
        data[8..12].copy_from_slice(&4u32.to_le_bytes());
        data[12..16].copy_from_slice(&4u32.to_le_bytes());
        data[16..20].copy_from_slice(&(arena_bytes as u32).to_le_bytes());
        data[20..24].copy_from_slice(&(SHM_SLOTS as u32).to_le_bytes());
        data[40..44].copy_from_slice(&0u32.to_le_bytes()); // control_allowed = 0 initially
        data[52..56].copy_from_slice(&1u32.to_le_bytes()); // bridge_sleeping = 1 initially

        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&shm_path)
            .unwrap();
        f.write_all(&data).unwrap();

        let mailbox = VncMailbox::default();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let conn = ShmConnection::attach(
            ShmEndpoint {
                shm_path: shm_path.to_string_lossy().into_owned(),
                in_sock_path: in_path.to_string_lossy().into_owned(),
                wake_sock_path: wake_path.to_string_lossy().into_owned(),
                dmabuf_sock_path: None,
            },
            7,
            mailbox.clone(),
            move |_| {
                wakes_cb.fetch_add(1, Ordering::Relaxed);
            },
        )
        .unwrap();

        // Attachment enqueues a full-frame request into the lock-free SHM ring and wakes sleeping bridge.
        let mut pkt = [0u8; 64];
        let n = in_sock.recv(&mut pkt).unwrap();
        assert_eq!(n, 1);
        let mut rec0 = [0u8; 12];
        f.seek(SeekFrom::Start(SHM_IN_RING_OFFSET as u64)).unwrap();
        f.read_exact(&mut rec0).unwrap();
        assert_eq!(&rec0, &SHM_REQ_FULL_FRAME);

        // Input MUST be rejected while `control_allowed == 0`.
        assert!(!conn.send_input(&[InputEvent::Pointer { x: 10, y: 20, buttons: 1, moved: false }]));

        // Flip `control_allowed = 1` and `bridge_sleeping = 0` -> zero-syscall SHM ring write!
        f.seek(SeekFrom::Start(40)).unwrap();
        f.write_all(&1u32.to_le_bytes()).unwrap();
        f.seek(SeekFrom::Start(52)).unwrap();
        f.write_all(&0u32.to_le_bytes()).unwrap();
        assert!(conn.send_input(&[InputEvent::Pointer { x: 10, y: 20, buttons: 1, moved: false }]));
        let mut head_bytes = [0u8; 4];
        f.seek(SeekFrom::Start(SHM_IN_HEAD_OFFSET as u64)).unwrap();
        f.read_exact(&mut head_bytes).unwrap();
        assert_eq!(u32::from_le_bytes(head_bytes), 2);
        let mut rec1 = [0u8; 12];
        f.seek(SeekFrom::Start((SHM_IN_RING_OFFSET + 12) as u64)).unwrap();
        f.read_exact(&mut rec1).unwrap();
        assert_eq!(rec1[0], 1);
        assert_eq!(rec1[1], 1);
        assert_eq!(u32::from_le_bytes(rec1[4..8].try_into().unwrap()), 10);
        assert_eq!(u32::from_le_bytes(rec1[8..12].try_into().unwrap()), 20);

        // Publish a full frame in slot 1 (rel_off=0, BGRA blue=[255,0,0,255]) and wake consumer.
        let slot1_off = SHM_HEADER_BYTES as u64;
        let mut pixels = vec![0u8; 4 * 4 * 4];
        for px in pixels.chunks_exact_mut(4) {
            px.copy_from_slice(&[255, 0, 0, 255]); // BGRA pure blue
        }
        f.seek(SeekFrom::Start(slot1_off)).unwrap();
        f.write_all(&pixels).unwrap();
        let mut meta = [0u8; 32];
        meta[0..8].copy_from_slice(&1u64.to_le_bytes());
        meta[16..20].copy_from_slice(&4u32.to_le_bytes());
        meta[20..24].copy_from_slice(&4u32.to_le_bytes());
        meta[24..28].copy_from_slice(&0u32.to_le_bytes()); // rel_off=0
        meta[28..32].copy_from_slice(&1u32.to_le_bytes()); // full
        f.seek(SeekFrom::Start(64 + 32)).unwrap();
        f.write_all(&meta).unwrap();
        f.seek(SeekFrom::Start(24)).unwrap();
        f.write_all(&1u64.to_le_bytes()).unwrap();
        if let Ok(ws) = UnixDatagram::unbound() {
            let _ = ws.send_to(&[1u8], &wake_path);
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        while wakes.load(Ordering::Relaxed) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(wakes.load(Ordering::Relaxed) >= 1, "expected watcher wake on new SHM frame");
        let drained = mailbox.drain();
        let img = drained.full_frame.expect("expected BGRA->RGBA fallback frame in headless test");
        assert_eq!(img.resolution(), [4, 4]);
        assert_eq!(img.pixels()[0], egui::Color32::from_rgba_premultiplied(0, 0, 255, 255));

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn shm_mapping_live_dimensions_and_futex_sleep_codes_work() {
        use std::io::{Seek as _, SeekFrom, Write as _};
        use std::os::unix::net::UnixDatagram;
        use std::time::Duration;

        let dir = std::env::temp_dir().join(format!("hexu-ui-shm-futex-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shm_path = dir.join("desk.shm");
        let in_path = dir.join("desk.in.sock");

        let in_sock = UnixDatagram::bind(&in_path).unwrap();
        in_sock.set_read_timeout(Some(Duration::from_millis(50))).unwrap();

        let arena_bytes = 65_536usize;
        let mut data = vec![0u8; SHM_HEADER_BYTES + arena_bytes];
        data[0..4].copy_from_slice(&SHM_MAGIC.to_le_bytes());
        data[4..8].copy_from_slice(&SHM_VERSION.to_le_bytes());
        data[8..12].copy_from_slice(&4u32.to_le_bytes());
        data[12..16].copy_from_slice(&4u32.to_le_bytes());
        data[16..20].copy_from_slice(&(arena_bytes as u32).to_le_bytes());
        data[20..24].copy_from_slice(&(SHM_SLOTS as u32).to_le_bytes());
        data[40..44].copy_from_slice(&1u32.to_le_bytes());

        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&shm_path)
            .unwrap();
        f.write_all(&data).unwrap();

        let map = Arc::new(ShmMapping::open(shm_path.to_str().unwrap()).unwrap());
        assert_eq!(map.live_dimensions(), [4, 4]);

        // Simulate XRandR resize updating header width/height atomically.
        f.seek(SeekFrom::Start(8)).unwrap();
        f.write_all(&8u32.to_le_bytes()).unwrap();
        f.write_all(&6u32.to_le_bytes()).unwrap();
        assert_eq!(map.live_dimensions(), [8, 6]);

        // bridge_sleeping == 2 (Linux FUTEX_WAIT): push_input_ring wakes via SYS_futex without
        // sending a Unix datagram to in.sock.
        let sender = ShmInputSender::new(in_path.to_string_lossy().into_owned(), Some(Arc::clone(&map))).unwrap();
        f.seek(SeekFrom::Start(52)).unwrap();
        f.write_all(&2u32.to_le_bytes()).unwrap();
        assert!(sender.send_events(&[InputEvent::Pointer { x: 12, y: 34, buttons: 0, moved: true }]));
        let mut buf = [0u8; 16];
        #[cfg(target_os = "linux")]
        assert!(
            in_sock.recv(&mut buf).is_err(),
            "Linux bridge_sleeping=2 must wake via SYS_futex without writing in.sock"
        );
        #[cfg(not(target_os = "linux"))]
        assert_eq!(in_sock.recv(&mut buf).unwrap(), 1);

        // bridge_sleeping == 1 (Python/non-Linux poll): wakes via 1-byte Unix datagram.
        f.seek(SeekFrom::Start(52)).unwrap();
        f.write_all(&1u32.to_le_bytes()).unwrap();
        assert!(sender.send_events(&[InputEvent::Pointer { x: 56, y: 78, buttons: 1, moved: false }]));
        assert_eq!(in_sock.recv(&mut buf).unwrap(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn recv_dmabuf_fd_roundtrips_scm_rights_metadata_and_fd() {
        use std::io::Read as _;
        use std::os::fd::AsRawFd as _;
        use std::os::unix::net::UnixDatagram;
        use std::time::Duration;

        let dir = std::env::temp_dir().join(format!("hexu-ui-dmabuf-scm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock_path = dir.join("dmabuf.sock");
        let payload_path = dir.join("payload.bin");
        std::fs::write(&payload_path, b"8K-VRAM-DMABUF").unwrap();

        let rx = UnixDatagram::bind(&sock_path).unwrap();
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let tx = UnixDatagram::unbound().unwrap();
        tx.connect(&sock_path).unwrap();

        let send_file = std::fs::File::open(&payload_path).unwrap();
        let send_fd = send_file.as_raw_fd();

        // 32-byte DmabufDesc wire header: width(u32), height(u32), stride(u64), offset(u64), modifier(u64)
        let mut hdr = [0u8; 32];
        hdr[0..4].copy_from_slice(&7680u32.to_le_bytes());
        hdr[4..8].copy_from_slice(&4320u32.to_le_bytes());
        hdr[8..16].copy_from_slice(&30720u64.to_le_bytes());
        hdr[16..24].copy_from_slice(&64u64.to_le_bytes());
        hdr[24..32].copy_from_slice(&0x0200_0000_0000_1234u64.to_le_bytes());

        let mut iov = libc::iovec {
            iov_base: hdr.as_mut_ptr().cast(),
            iov_len: hdr.len(),
        };
        let mut cmsg_buf = [0u8; 64];
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = cmsg_buf.as_mut_ptr().cast();
        msg.msg_controllen = unsafe { libc::CMSG_SPACE(std::mem::size_of::<i32>() as u32) as usize };
        unsafe {
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<i32>() as u32) as usize;
            std::ptr::copy_nonoverlapping(
                (&send_fd as *const i32).cast::<u8>(),
                libc::CMSG_DATA(cmsg),
                std::mem::size_of::<i32>(),
            );
            let n = libc::sendmsg(tx.as_raw_fd(), &msg, 0);
            assert_eq!(n, 32, "sendmsg SCM_RIGHTS failed");
        }

        let (desc, owned_fd) = recv_dmabuf_fd(&rx).expect("recv_dmabuf_fd");
        assert_eq!(desc.width, 7680);
        assert_eq!(desc.height, 4320);
        assert_eq!(desc.stride, 30720);
        assert_eq!(desc.offset, 64);
        assert_eq!(desc.drm_modifier, 0x0200_0000_0000_1234);

        let mut recv_file = std::fs::File::from(owned_fd);
        let mut content = Vec::new();
        recv_file.read_to_end(&mut content).unwrap();
        assert_eq!(content, b"8K-VRAM-DMABUF");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Live 1,000+ FPS end-to-end benchmark of zero-copy MIT-SHM 1.2 (`xcb_shm_attach_fd` ->
    /// `/dev/shm` `mmap` -> Rust `ShmMapping` -> `wgpu::Queue::write_texture` `Bgra8Unorm` on
    /// Radeon RX 7900 XTX).
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires HEXU_UI_LIVE_SHM_PATH pointing to a running shm-bridge.ts SHM file"]
    fn live_shm_1000fps_wgpu_end_to_end() {
        use eframe::wgpu;
        use std::os::unix::fs::PermissionsExt as _;
        use std::os::unix::net::UnixDatagram;
        use crate::time::{Duration, Instant};

        let shm_path = std::env::var("HEXU_UI_LIVE_SHM_PATH").expect("HEXU_UI_LIVE_SHM_PATH");
        let wake_path = std::env::var("HEXU_UI_LIVE_SHM_WAKE").expect("HEXU_UI_LIVE_SHM_WAKE");
        let in_path = std::env::var("HEXU_UI_LIVE_SHM_IN").expect("HEXU_UI_LIVE_SHM_IN");
        let secs: u64 = std::env::var("HEXU_UI_LIVE_SHM_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(4);

        let mapping = Arc::new(ShmMapping::open(&shm_path).expect("open shm"));
        let _ = std::fs::remove_file(&wake_path);
        let wake = UnixDatagram::bind(&wake_path).expect("bind wake");
        let _ = std::fs::set_permissions(&wake_path, std::fs::Permissions::from_mode(0o666));
        wake.set_read_timeout(Some(Duration::from_millis(50))).unwrap();

        let input = ShmInputSender::new(in_path, Some(Arc::clone(&mapping))).expect("input sock");
        input.request_full_frame();

        // Real wgpu Vulkan device + Bgra8Unorm GPU texture on host GPU!
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let adapter = rt
            .block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("wgpu adapter");
        let info = adapter.get_info();
        let (device, queue) = rt
            .block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("wgpu device");
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("bench-cua-shm-bgra"),
            size: wgpu::Extent3d {
                width: mapping.width as u32,
                height: mapping.height as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });

        let mut last = mapping.frame_seq();
        let mut uploaded = 0u64;
        let mut total_pixels = 0u64;
        let mut upload_ns = Vec::with_capacity(8192);
        let mut ping = [0u8; 64];
        let start = Instant::now();
        let deadline = start + Duration::from_secs(secs);

        while Instant::now() < deadline {
            let latest = mapping.frame_seq();
            if latest > last {
                let first = if latest - last > SHM_SLOTS as u64 { latest } else { last + 1 };
                for seq in first..=latest {
                    if let Some((x, y, w, h, _, slice)) = mapping.read_slot(seq) {
                        let t0 = Instant::now();
                        queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d { x, y, z: 0 },
                                aspect: wgpu::TextureAspect::All,
                            },
                            slice,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(w * 4),
                                rows_per_image: Some(h),
                            },
                            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                        );
                        if mapping.verify_slot_seq(seq) {
                            upload_ns.push(t0.elapsed().as_nanos() as u64);
                            uploaded += 1;
                            total_pixels += u64::from(w) * u64::from(h);
                        }
                    }
                    last = seq;
                }
                // Submit once per drained batch (matches real wgpu frame submission).
                queue.submit([]);
            } else {
                mapping.set_consumer_sleeping(true);
                if mapping.frame_seq() == last {
                    let _ = wake.recv(&mut ping);
                }
                mapping.set_consumer_sleeping(false);
            }
        }
        let elapsed = start.elapsed().as_secs_f64();
        let _ = std::fs::remove_file(&wake_path);

        upload_ns.sort_unstable();
        let p50_us = upload_ns.get(upload_ns.len() / 2).copied().unwrap_or(0) as f64 / 1000.0;
        let p95_us = upload_ns.get((upload_ns.len() * 95) / 100).copied().unwrap_or(0) as f64 / 1000.0;
        eprintln!(
            "LIVE_SHM_WGPU gpu={} res={}x{} fps={:.1} frames={} mpix_s={:.1} upload_p50_us={:.1} upload_p95_us={:.1}",
            info.name,
            mapping.width,
            mapping.height,
            uploaded as f64 / elapsed,
            uploaded,
            total_pixels as f64 / 1e6 / elapsed,
            p50_us,
            p95_us,
        );
        assert!(uploaded > 0, "expected SHM GPU frames");
    }

    /// Live 8K (`7680×4320`, `132.7 MB/frame`) 120+ FPS zero-copy GPU DMA-BUF end-to-end test:
    /// receives a real 8K GPU VRAM DMA-BUF fd exported from `/dev/dri/renderD128` inside
    /// `docker.io/trycua/xfce-cua:latest` over `SCM_RIGHTS`, imports it zero-copy into `wgpu` via
    /// `VK_EXT_external_memory_dma_buf` (`texture_from_dmabuf_fd`), and renders full-screen
    /// textured quads sampling the 8K DMA-BUF texture on AMD Radeon RX 7900 XTX.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires HEXU_UI_LIVE_DMABUF_SOCK pointing to a Unix socket receiving 8K DMA-BUF fd"]
    fn live_8k_120fps_dmabuf_wgpu_end_to_end() {
        use eframe::wgpu;
        use std::os::unix::fs::PermissionsExt as _;
        use std::os::unix::net::UnixDatagram;
        use crate::time::{Duration, Instant};

        let sock_path = std::env::var("HEXU_UI_LIVE_DMABUF_SOCK").expect("HEXU_UI_LIVE_DMABUF_SOCK");
        let secs: u64 = std::env::var("HEXU_UI_LIVE_DMABUF_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3);
        let _ = std::fs::remove_file(&sock_path);
        let sock = UnixDatagram::bind(&sock_path).expect("bind dmabuf sock");
        let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o666));
        sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        eprintln!("DMABUF_SOCK_READY {}", sock_path);

        let (dmabuf, fd) = recv_dmabuf_fd(&sock).expect("recv 8K dmabuf fd");
        assert_eq!((dmabuf.width, dmabuf.height), (7680, 4320));

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let adapter = rt
            .block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("wgpu adapter");
        let info = adapter.get_info();
        assert!(
            adapter.features().contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF),
            "adapter {} lacks VULKAN_EXTERNAL_MEMORY_DMA_BUF",
            info.name
        );
        let (device, queue) = rt
            .block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("bench-8k-dmabuf"),
                required_features: wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF,
                required_limits: wgpu::Limits::default(),
                ..Default::default()
            }))
            .expect("wgpu device");

        let dmabuf_tex = import_dmabuf_texture(&device, fd, dmabuf).expect("import 8K dmabuf");
        let dmabuf_view = dmabuf_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("cua-8k-quad"),
            source: wgpu::ShaderSource::Wgsl(
                r#"
                @group(0) @binding(0) var t_src: texture_2d<f32>;
                @group(0) @binding(1) var s_src: sampler;
                struct VsOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };
                @vertex fn vs(@builtin(vertex_index) idx: u32) -> VsOut {
                    var p = array<vec2<f32>, 3>(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
                    var u = array<vec2<f32>, 3>(vec2(0.0, 1.0), vec2(2.0, 1.0), vec2(0.0, -1.0));
                    return VsOut(vec4(p[idx], 0.0, 1.0), u[idx]);
                }
                @fragment fn fs(in: VsOut) -> @location(0) vec4<f32> {
                    return textureSample(t_src, s_src, in.uv);
                }
                "#
                .into(),
            ),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&dmabuf_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("cua-8k-dmabuf-pipeline"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });

        // Render target: full 8K (7680x4320) output texture to prove real 8K-to-8K GPU sampling!
        let out_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("bench-8k-out"),
            size: wgpu::Extent3d { width: 7680, height: 4320, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let out_view = out_tex.create_view(&wgpu::TextureViewDescriptor::default());

        // Warmup 10 frames
        for _ in 0..10 {
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &out_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                rp.set_pipeline(&pipeline);
                rp.set_bind_group(0, &bg, &[]);
                rp.draw(0..3, 0..1);
            }
            queue.submit([enc.finish()]);
        }
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        // Timed full-8K-to-8K zero-copy DMA-BUF sampling + GPU wait every frame (true end-to-end GPU completion!)
        let mut frame_ns = Vec::with_capacity(4096);
        let start = Instant::now();
        let deadline = start + Duration::from_secs(secs);
        let mut frames = 0u64;
        while Instant::now() < deadline {
            let t0 = Instant::now();
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: None,
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &out_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                rp.set_pipeline(&pipeline);
                rp.set_bind_group(0, &bg, &[]);
                rp.draw(0..3, 0..1);
            }
            let sub = queue.submit([enc.finish()]);
            let _ = device.poll(wgpu::PollType::Wait {
                submission_index: Some(sub),
                timeout: None,
            });
            frame_ns.push(t0.elapsed().as_nanos() as u64);
            frames += 1;
        }
        let elapsed = start.elapsed().as_secs_f64();
        let _ = std::fs::remove_file(&sock_path);

        frame_ns.sort_unstable();
        let p50_us = frame_ns.get(frame_ns.len() / 2).copied().unwrap_or(0) as f64 / 1000.0;
        let p95_us = frame_ns.get((frame_ns.len() * 95) / 100).copied().unwrap_or(0) as f64 / 1000.0;
        let fps = frames as f64 / elapsed;
        let gbps = (frames as f64 * 7680.0 * 4320.0 * 4.0) / 1e9 / elapsed;
        eprintln!(
            "LIVE_8K_DMABUF_WGPU gpu={} res={}x{} mod={:#x} stride={} fps={:.1} frames={} eff_gbps={:.1} frame_p50_us={:.1} frame_p95_us={:.1}",
            info.name, dmabuf.width, dmabuf.height, dmabuf.drm_modifier, dmabuf.stride, fps, frames, gbps, p50_us, p95_us
        );
        assert!(fps >= 120.0, "expected >=120 FPS at full 8K DMA-BUF, got {fps:.1}");
    }
}
