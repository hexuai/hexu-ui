//! Unprivileged per-process TCP network I/O sampling on Linux via `NETLINK_SOCK_DIAG`.
//!
//! Queries `SOCK_DIAG_BY_FAMILY` (`AF_INET` and `AF_INET6`, `IPPROTO_TCP`) with `INET_DIAG_INFO`
//! to read kernel `tcp_info` byte counters (`tcpi_bytes_received`, `tcpi_bytes_sent` /
//! `tcpi_bytes_acked`) per socket inode + 64-bit kernel socket cookie. Deltas are matched to
//! tracked processes via their `/proc/<pid>/fd/*` `socket:[<inode>]` links.

use super::{INTERVAL, NetConnection, NetUse};
use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::time::Duration;

const SOCK_DIAG_BY_FAMILY: u16 = 20;
const INET_DIAG_INFO: u16 = 2;
/// Bitmask for `inet_diag_req_v2.idiag_ext` requesting `INET_DIAG_INFO`.
const INET_DIAG_EXT_INFO: u8 = 1 << (INET_DIAG_INFO - 1);
/// Active TCP states (excludes `TCP_LISTEN` (10) and `TCP_TIME_WAIT` (6), which hold no data I/O).
const TCP_DATA_STATES: u32 = (1 << 1) // ESTABLISHED
    | (1 << 2) // SYN_SENT
    | (1 << 3) // SYN_RECV
    | (1 << 4) // FIN_WAIT1
    | (1 << 5) // FIN_WAIT2
    | (1 << 7) // CLOSE
    | (1 << 8) // CLOSE_WAIT
    | (1 << 9) // LAST_ACK
    | (1 << 11); // CLOSING

const NLMSG_HDRLEN: usize = 16;
const INET_DIAG_MSG_LEN: usize = 72;
const TCP_INFO_ACKED_OFF: usize = 120;
const TCP_INFO_RECV_OFF: usize = 128;
const TCP_INFO_MIN_LEN: usize = 136;
const TCP_INFO_SENT_OFF: usize = 200;
const TCP_INFO_SENT_LEN: usize = 208;
const RECV_BUF_BYTES: usize = 64 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
struct InetDiagSockId {
    sport: u16,
    dport: u16,
    src: [u32; 4],
    dst: [u32; 4],
    if_idx: u32,
    cookie: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InetDiagReqV2 {
    sdiag_family: u8,
    sdiag_protocol: u8,
    idiag_ext: u8,
    pad: u8,
    idiag_states: u32,
    id: InetDiagSockId,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DiagRequest {
    nlh: libc::nlmsghdr,
    req: InetDiagReqV2,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SocketSample {
    inode: u64,
    cookie: u64,
    remote: String,
    rx: u64,
    tx: u64,
}

/// Output of one network I/O sample across all active TCP sockets.
#[derive(Default)]
pub(super) struct NetSample {
    /// Whether `NETLINK_SOCK_DIAG` is supported and responded on this host.
    pub available: bool,
    /// Per-socket-inode receive/transmit bytes per second over the last interval.
    pub inode_rates: HashMap<u64, NetUse>,
    /// Per-socket-inode remote endpoint (`ip:port`) for active TCP sockets.
    pub inode_remotes: HashMap<u64, String>,
}

/// Samples cumulative per-socket TCP byte counters and computes rates across intervals.
pub(super) struct NetSampler {
    sock: Option<OwnedFd>,
    seq: u32,
    buf: Vec<u8>,
    /// Previous `(inode, cookie) -> (rx_bytes, tx_bytes)` across all active TCP sockets.
    prev: HashMap<(u64, u64), (u64, u64)>,
    has_baseline: bool,
}

impl NetSampler {
    pub(super) fn new() -> Self {
        Self {
            sock: None,
            seq: 0,
            buf: Vec::new(),
            prev: HashMap::new(),
            has_baseline: false,
        }
    }

    pub(super) fn sample(&mut self, elapsed: Option<Duration>) -> NetSample {
        let Some(current) = self.dump_tcp_sockets() else {
            self.prev.clear();
            self.has_baseline = false;
            return NetSample::default();
        };
        let mut next_prev = HashMap::with_capacity(current.len());
        let mut inode_deltas: HashMap<u64, NetUse> = HashMap::new();
        let mut inode_remotes: HashMap<u64, String> = HashMap::with_capacity(current.len());
        // Treat the first sample and samples returning from a long pause as baseline-only.
        let seconds = elapsed
            .filter(|dt| self.has_baseline && *dt <= INTERVAL * 2)
            .map(|dt| dt.as_secs_f64().max(0.001));

        for sock in current {
            let key = (sock.inode, sock.cookie);
            if !sock.remote.is_empty() {
                inode_remotes.entry(sock.inode).or_insert(sock.remote);
            }
            if seconds.is_some() {
                let (drx, dtx) = match self.prev.get(&key) {
                    Some(&(prev_rx, prev_tx)) => {
                        (sock.rx.saturating_sub(prev_rx), sock.tx.saturating_sub(prev_tx))
                    }
                    // Socket opened since the last warm sample: all transferred bytes are new.
                    None => (sock.rx, sock.tx),
                };
                if drx > 0 || dtx > 0 {
                    let entry = inode_deltas.entry(sock.inode).or_default();
                    entry.rx = entry.rx.saturating_add(drx);
                    entry.tx = entry.tx.saturating_add(dtx);
                }
            }
            next_prev.insert(key, (sock.rx, sock.tx));
        }

        self.prev = next_prev;
        self.has_baseline = true;

        let inode_rates = match seconds {
            Some(s) => inode_deltas
                .into_iter()
                .map(|(inode, bytes)| (inode, bytes.per_second(s)))
                .filter(|(_, rate)| rate.total() > 0)
                .collect(),
            None => HashMap::new(),
        };
        NetSample {
            available: true,
            inode_rates,
            inode_remotes,
        }
    }

    fn ensure_socket(&mut self) -> Option<i32> {
        if let Some(fd) = &self.sock {
            return Some(fd.as_raw_fd());
        }
        // SAFETY: `socket` takes only scalar arguments.
        let raw = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
                libc::NETLINK_SOCK_DIAG,
            )
        };
        if raw < 0 {
            return None;
        }
        // SAFETY: `raw` is a valid newly opened file descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let timeout = libc::timeval {
            tv_sec: 0,
            tv_usec: 250_000,
        };
        // SAFETY: `timeout` is a valid `timeval` of size `size_of::<libc::timeval>()`.
        let _ = unsafe {
            libc::setsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                std::ptr::from_ref(&timeout).cast(),
                size_of::<libc::timeval>() as libc::socklen_t,
            )
        };
        let raw = fd.as_raw_fd();
        self.sock = Some(fd);
        Some(raw)
    }

    fn dump_tcp_sockets(&mut self) -> Option<Vec<SocketSample>> {
        let fd = self.ensure_socket()?;
        if self.buf.len() < RECV_BUF_BYTES {
            self.buf.resize(RECV_BUF_BYTES, 0);
        }
        let mut samples = Vec::new();
        let mut any_ok = false;
        for family in [libc::AF_INET as u8, libc::AF_INET6 as u8] {
            match self.dump_family(fd, family, &mut samples) {
                Ok(()) => any_ok = true,
                // IPv6 may be disabled on a host; keep going if IPv4 succeeded.
                Err(err) if family == libc::AF_INET6 as u8 && any_ok => {
                    let _ = err;
                }
                Err(_) => {
                    // Drop the socket so the next sample starts cleanly with no unread packets.
                    self.sock = None;
                    return None;
                }
            }
        }
        any_ok.then_some(samples)
    }

    fn dump_family(&mut self, fd: i32, family: u8, out: &mut Vec<SocketSample>) -> Result<(), i32> {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        let request = DiagRequest {
            nlh: libc::nlmsghdr {
                nlmsg_len: size_of::<DiagRequest>() as u32,
                nlmsg_type: SOCK_DIAG_BY_FAMILY,
                nlmsg_flags: (libc::NLM_F_REQUEST | libc::NLM_F_DUMP) as u16,
                nlmsg_seq: seq,
                nlmsg_pid: 0,
            },
            req: InetDiagReqV2 {
                sdiag_family: family,
                sdiag_protocol: libc::IPPROTO_TCP as u8,
                idiag_ext: INET_DIAG_EXT_INFO,
                pad: 0,
                idiag_states: TCP_DATA_STATES,
                id: InetDiagSockId {
                    sport: 0,
                    dport: 0,
                    src: [0; 4],
                    dst: [0; 4],
                    if_idx: 0,
                    cookie: [0; 2],
                },
            },
        };
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        // SAFETY: `request` and `addr` are initialized repr(C) structs matching the lengths passed.
        let sent = unsafe {
            libc::sendto(
                fd,
                std::ptr::from_ref(&request).cast(),
                size_of::<DiagRequest>(),
                0,
                std::ptr::from_ref(&addr).cast(),
                size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            )
        };
        if sent < 0 {
            return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO));
        }

        loop {
            // SAFETY: `self.buf` is valid writable memory of length `self.buf.len()`.
            let n = unsafe { libc::recv(fd, self.buf.as_mut_ptr().cast(), self.buf.len(), 0) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err.raw_os_error().unwrap_or(libc::EIO));
            }
            if n == 0 {
                return Ok(());
            }
            match parse_netlink_chunk(&self.buf[..n as usize], seq, out) {
                ChunkResult::Continue => {}
                ChunkResult::Done => return Ok(()),
                ChunkResult::Error(code) => return Err(code),
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ChunkResult {
    Continue,
    Done,
    Error(i32),
}

#[inline]
const fn nlmsg_align(len: usize) -> usize {
    (len + 3) & !3
}

fn read_u16(bytes: &[u8], off: usize) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_ne_bytes(slice))
}

fn read_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_ne_bytes(slice))
}

fn read_u64(bytes: &[u8], off: usize) -> Option<u64> {
    let slice: [u8; 8] = bytes.get(off..off + 8)?.try_into().ok()?;
    Some(u64::from_ne_bytes(slice))
}

fn parse_netlink_chunk(buf: &[u8], expected_seq: u32, out: &mut Vec<SocketSample>) -> ChunkResult {
    let mut off = 0usize;
    while off + NLMSG_HDRLEN <= buf.len() {
        let Some(nlmsg_len) = read_u32(buf, off).map(|v| v as usize) else {
            break;
        };
        let Some(nlmsg_type) = read_u16(buf, off + 4) else {
            break;
        };
        let Some(nlmsg_seq) = read_u32(buf, off + 8) else {
            break;
        };
        if nlmsg_len < NLMSG_HDRLEN || off + nlmsg_len > buf.len() {
            break;
        }
        let payload = &buf[off + NLMSG_HDRLEN..off + nlmsg_len];
        if nlmsg_seq == expected_seq {
            if nlmsg_type == libc::NLMSG_DONE as u16 {
                return ChunkResult::Done;
            }
            if nlmsg_type == libc::NLMSG_ERROR as u16 {
                let err = read_u32(payload, 0).map_or(libc::EIO, |v| -(v as i32));
                if err != 0 {
                    return ChunkResult::Error(err);
                }
                return ChunkResult::Done;
            }
            if nlmsg_type == SOCK_DIAG_BY_FAMILY
                && let Some(sample) = parse_inet_diag_msg(payload)
            {
                out.push(sample);
            }
        }
        let step = nlmsg_align(nlmsg_len);
        if step == 0 {
            break;
        }
        off = off.saturating_add(step);
    }
    ChunkResult::Continue
}

fn format_remote_endpoint(family: u8, payload: &[u8]) -> String {
    let Some(dport_be) = payload.get(6..8).and_then(|s| <[u8; 2]>::try_from(s).ok()) else {
        return String::new();
    };
    let port = u16::from_be_bytes(dport_be);
    if port == 0 {
        return String::new();
    }
    if family == libc::AF_INET as u8 {
        let Some(addr) = payload.get(24..28).and_then(|s| <[u8; 4]>::try_from(s).ok()) else {
            return String::new();
        };
        let ip = Ipv4Addr::from(addr);
        if ip.is_unspecified() {
            return String::new();
        }
        format!("{ip}:{port}")
    } else if family == libc::AF_INET6 as u8 {
        let Some(addr) = payload.get(24..40).and_then(|s| <[u8; 16]>::try_from(s).ok()) else {
            return String::new();
        };
        let ip6 = Ipv6Addr::from(addr);
        if ip6.is_unspecified() {
            return String::new();
        }
        if let Some(v4) = ip6.to_ipv4_mapped() {
            format!("{v4}:{port}")
        } else {
            format!("[{ip6}]:{port}")
        }
    } else {
        String::new()
    }
}

fn parse_inet_diag_msg(payload: &[u8]) -> Option<SocketSample> {
    if payload.len() < INET_DIAG_MSG_LEN {
        return None;
    }
    let family = payload[0];
    let cookie = read_u64(payload, 44)?;
    let inode = u64::from(read_u32(payload, 68)?);
    if inode == 0 {
        return None;
    }
    let remote = format_remote_endpoint(family, payload);
    let mut attr_off = INET_DIAG_MSG_LEN;
    while attr_off + 4 <= payload.len() {
        let rta_len = usize::from(read_u16(payload, attr_off)?);
        let rta_type = read_u16(payload, attr_off + 2)? & 0x3fff;
        if rta_len < 4 || attr_off + rta_len > payload.len() {
            break;
        }
        if rta_type == INET_DIAG_INFO {
            let info = &payload[attr_off + 4..attr_off + rta_len];
            if info.len() >= TCP_INFO_MIN_LEN {
                let bytes_acked = read_u64(info, TCP_INFO_ACKED_OFF)?;
                let bytes_received = read_u64(info, TCP_INFO_RECV_OFF)?;
                let bytes_sent = if info.len() >= TCP_INFO_SENT_LEN {
                    read_u64(info, TCP_INFO_SENT_OFF)?
                } else {
                    bytes_acked
                };
                return Some(SocketSample {
                    inode,
                    cookie,
                    remote,
                    rx: bytes_received,
                    tx: bytes_sent,
                });
            }
        }
        let step = nlmsg_align(rta_len);
        if step == 0 {
            break;
        }
        attr_off = attr_off.saturating_add(step);
    }
    None
}

/// Attributes each active socket inode to one owning PID so forked children sharing an fd
/// do not double-count network bytes in parent/project rollups.
pub(super) fn attribute_inodes(
    pid_inodes: &[(u32, u32, Vec<u64>)],
    inode_rates: &HashMap<u64, NetUse>,
    inode_remotes: &HashMap<u64, String>,
) -> (HashMap<u32, NetUse>, HashMap<u32, Vec<NetConnection>>) {
    if inode_rates.is_empty() && inode_remotes.is_empty() {
        return (HashMap::new(), HashMap::new());
    }
    let mut holders: HashMap<u64, Vec<(u32, u32)>> = HashMap::new();
    for (pid, parent, inodes) in pid_inodes {
        for &inode in inodes {
            if inode_rates.contains_key(&inode) || inode_remotes.contains_key(&inode) {
                holders.entry(inode).or_default().push((*pid, *parent));
            }
        }
    }
    let mut per_pid: HashMap<u32, NetUse> = HashMap::new();
    let mut per_pid_conns: HashMap<u32, HashMap<String, NetUse>> = HashMap::new();
    for (inode, mut owners) in holders {
        owners.sort_unstable_by_key(|&(pid, _)| pid);
        let owner_pid = owners
            .iter()
            .find(|&&(_, parent)| !owners.iter().any(|&(other_pid, _)| other_pid == parent))
            .map_or(owners[0].0, |&(pid, _)| pid);
        let rate = inode_rates.get(&inode).copied().unwrap_or_default();
        if rate.total() > 0 {
            let entry = per_pid.entry(owner_pid).or_default();
            *entry = *entry + rate;
        }
        if let Some(remote) = inode_remotes.get(&inode) {
            let entry = per_pid_conns
                .entry(owner_pid)
                .or_default()
                .entry(remote.clone())
                .or_default();
            *entry = *entry + rate;
        }
    }
    let conns = per_pid_conns
        .into_iter()
        .map(|(pid, map)| {
            let mut list: Vec<NetConnection> = map
                .into_iter()
                .map(|(remote, rate)| NetConnection { remote, rate })
                .collect();
            list.sort_by(|a, b| {
                b.rate
                    .total()
                    .cmp(&a.rate.total())
                    .then_with(|| a.remote.cmp(&b.remote))
            });
            list.truncate(6);
            (pid, list)
        })
        .collect();
    (per_pid, conns)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};

    fn make_diag_frame(seq: u32, inode: u32, cookie: u64, rx: u64, tx: u64, short_info: bool) -> Vec<u8> {
        let info_len = if short_info { TCP_INFO_MIN_LEN } else { TCP_INFO_SENT_LEN };
        let rta_len = 4 + info_len;
        let payload_len = INET_DIAG_MSG_LEN + nlmsg_align(rta_len);
        let msg_len = NLMSG_HDRLEN + payload_len;
        let mut buf = vec![0u8; msg_len];
        buf[0..4].copy_from_slice(&(msg_len as u32).to_ne_bytes());
        buf[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
        buf[8..12].copy_from_slice(&seq.to_ne_bytes());

        let msg = &mut buf[NLMSG_HDRLEN..];
        msg[0] = libc::AF_INET as u8;
        msg[6..8].copy_from_slice(&443u16.to_be_bytes());
        msg[24..28].copy_from_slice(&[104, 18, 11, 66]);
        msg[44..52].copy_from_slice(&cookie.to_ne_bytes());
        msg[68..72].copy_from_slice(&inode.to_ne_bytes());

        let attr = &mut msg[INET_DIAG_MSG_LEN..];
        attr[0..2].copy_from_slice(&(rta_len as u16).to_ne_bytes());
        attr[2..4].copy_from_slice(&INET_DIAG_INFO.to_ne_bytes());
        let info = &mut attr[4..4 + info_len];
        info[TCP_INFO_ACKED_OFF..TCP_INFO_ACKED_OFF + 8].copy_from_slice(&tx.to_ne_bytes());
        info[TCP_INFO_RECV_OFF..TCP_INFO_RECV_OFF + 8].copy_from_slice(&rx.to_ne_bytes());
        if !short_info {
            info[TCP_INFO_SENT_OFF..TCP_INFO_SENT_OFF + 8].copy_from_slice(&tx.to_ne_bytes());
        }
        buf
    }

    #[test]
    fn parses_synthetic_diag_frame_and_done_marker() {
        let mut chunk = make_diag_frame(7, 4242, 0xdead_beef, 12_000, 34_000, false);
        chunk.extend_from_slice(&make_diag_frame(7, 9001, 0x1234, 500, 700, true));
        // Append NLMSG_DONE
        let mut done = vec![0u8; NLMSG_HDRLEN];
        done[0..4].copy_from_slice(&(NLMSG_HDRLEN as u32).to_ne_bytes());
        done[4..6].copy_from_slice(&(libc::NLMSG_DONE as u16).to_ne_bytes());
        done[8..12].copy_from_slice(&7u32.to_ne_bytes());
        chunk.extend_from_slice(&done);

        let mut out = Vec::new();
        assert_eq!(parse_netlink_chunk(&chunk, 7, &mut out), ChunkResult::Done);
        assert_eq!(
            out,
            vec![
                SocketSample {
                    inode: 4242,
                    cookie: 0xdead_beef,
                    remote: "104.18.11.66:443".into(),
                    rx: 12_000,
                    tx: 34_000,
                },
                SocketSample {
                    inode: 9001,
                    cookie: 0x1234,
                    remote: "104.18.11.66:443".into(),
                    rx: 500,
                    tx: 700,
                },
            ]
        );
    }

    #[test]
    fn shared_socket_inode_is_attributed_to_parent_only() {
        let pid_inodes = vec![
            (100, 1, vec![555, 777]),
            (101, 100, vec![555]),
            (102, 101, vec![555, 888]),
        ];
        let rates = HashMap::from([
            (555, NetUse { rx: 1000, tx: 2000 }),
            (777, NetUse { rx: 100, tx: 0 }),
            (888, NetUse { rx: 0, tx: 500 }),
        ]);
        let remotes = HashMap::from([(555, "1.1.1.1:443".into())]);
        let (attributed, conns) = attribute_inodes(&pid_inodes, &rates, &remotes);
        assert_eq!(attributed.get(&100), Some(&NetUse { rx: 1100, tx: 2000 }));
        assert_eq!(attributed.get(&101), None);
        assert_eq!(attributed.get(&102), Some(&NetUse { rx: 0, tx: 500 }));
        assert_eq!(conns.get(&100).map(|v| v[0].remote.as_str()), Some("1.1.1.1:443"));
    }

    #[test]
    fn measures_real_tcp_loopback_traffic_for_current_process() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let mut client = TcpStream::connect(addr).expect("connect");
        let (mut server, _) = listener.accept().expect("accept");

        let mut sampler = NetSampler::new();
        let baseline = sampler.sample(None);
        assert!(baseline.available, "NETLINK_SOCK_DIAG should be available on Linux");
        assert!(baseline.inode_rates.is_empty());

        let payload = vec![0x5au8; 64 * 1024];
        client.write_all(&payload).expect("write");
        let mut received = vec![0u8; payload.len()];
        server.read_exact(&mut received).expect("read");

        let sample = sampler.sample(Some(Duration::from_secs(1)));
        assert!(sample.available);

        // Find our own process's open socket inodes from /proc/self/fd.
        let mut my_inodes = Vec::new();
        for entry in std::fs::read_dir("/proc/self/fd").expect("proc self fd").flatten() {
            if let Ok(target) = std::fs::read_link(entry.path())
                && let Some(text) = target.to_str()
                && let Some(rest) = text.strip_prefix("socket:[")
                && let Some(num) = rest.strip_suffix(']')
                && let Ok(inode) = num.parse::<u64>()
            {
                my_inodes.push(inode);
            }
        }
        let pid = std::process::id();
        let (attributed, conns) =
            attribute_inodes(&[(pid, 0, my_inodes)], &sample.inode_rates, &sample.inode_remotes);
        let net = attributed.get(&pid).copied().unwrap_or_default();
        assert!(
            net.rx >= 60 * 1024 && net.tx >= 60 * 1024,
            "expected >= 60 KiB/s rx and tx for loopback transfer, got {net:?}"
        );
        assert!(
            conns.get(&pid).is_some_and(|list| !list.is_empty()),
            "expected active loopback connection endpoint"
        );
    }
}
