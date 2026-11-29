//! TCP and UDP sockets and name resolution (`net` effect, spec 15).
//!
//! Sockets start in blocking mode. The scheduler (U19) switches them to
//! non-blocking with `vow_*_set_nonblocking`, retries on `VOW_E_WOULD_BLOCK`
//! and parks the task on the poller (`poll.rs`) until the socket is ready, so
//! network calls are park points that can be cancelled (KTD8). Connecting
//! has a non-blocking form too (`vow_tcp_connect_start` and
//! `vow_tcp_connect_finish`). Name resolution and the blocking
//! `vow_tcp_connect` block the thread and run inside the blocking-call hooks.
//!
//! Socket handles are only ever borrowed shared: the OS socket calls are
//! thread-safe, so one task may read while another writes or the poller
//! inspects the socket.

use crate::blocking;
use crate::buf::{
    free_handle, into_handle, need, put, shared, slice, slice_mut, tri, tri_io, utf8, VowBuf,
};
use crate::error::{
    from_io, io_status, status, VowStatus, VOW_E_CONNECTION_REFUSED, VOW_E_INVALID_INPUT,
    VOW_E_NOT_FOUND, VOW_E_WOULD_BLOCK, VOW_OK,
};
use socket2::{Domain, Protocol, Socket, Type};
use std::io::{Read, Write};
use std::net::{
    Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV4, SocketAddrV6, TcpListener, TcpStream,
    ToSocketAddrs, UdpSocket,
};
use std::time::Duration;

/// A socket address. `family` is 4 or 6; for IPv4 only the first four bytes
/// of `ip` are used.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct VowSockAddr {
    pub family: u8,
    pub _pad: u8,
    pub port: u16,
    pub flowinfo: u32,
    pub scope_id: u32,
    pub ip: [u8; 16],
}

impl VowSockAddr {
    pub fn from_std(a: SocketAddr) -> VowSockAddr {
        let mut ip = [0u8; 16];
        match a {
            SocketAddr::V4(v4) => {
                ip[..4].copy_from_slice(&v4.ip().octets());
                VowSockAddr {
                    family: 4,
                    port: v4.port(),
                    ip,
                    ..Default::default()
                }
            }
            SocketAddr::V6(v6) => {
                ip.copy_from_slice(&v6.ip().octets());
                VowSockAddr {
                    family: 6,
                    _pad: 0,
                    port: v6.port(),
                    flowinfo: v6.flowinfo(),
                    scope_id: v6.scope_id(),
                    ip,
                }
            }
        }
    }

    pub fn to_std(&self) -> Option<SocketAddr> {
        match self.family {
            4 => {
                let o: [u8; 4] = self.ip[..4].try_into().ok()?;
                Some(SocketAddr::V4(SocketAddrV4::new(
                    Ipv4Addr::from(o),
                    self.port,
                )))
            }
            6 => Some(SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::from(self.ip),
                self.port,
                self.flowinfo,
                self.scope_id,
            ))),
            _ => None,
        }
    }
}

unsafe fn addr_in(a: *const VowSockAddr) -> Result<SocketAddr, VowStatus> {
    a.as_ref()
        .and_then(VowSockAddr::to_std)
        .ok_or_else(|| status(VOW_E_INVALID_INPUT))
}

fn timeout(ms: i64) -> Option<Duration> {
    (ms > 0).then(|| Duration::from_millis(ms as u64))
}

pub struct VowTcpStream(pub(crate) TcpStream);

impl VowTcpStream {
    #[doc(hidden)]
    pub fn into_inner(self) -> TcpStream {
        self.0
    }
}
pub struct VowTcpListener(TcpListener);
pub struct VowUdpSocket(UdpSocket);

/// Parses `"1.2.3.4:80"` or `"[::1]:80"` into `*out`. No name lookup.
#[no_mangle]
pub unsafe extern "C" fn vow_net_parse_addr(
    text: *const u8,
    len: usize,
    out: *mut VowSockAddr,
) -> VowStatus {
    tri!(need(out));
    let s = tri!(utf8(text, len));
    match s.parse::<SocketAddr>() {
        Ok(a) => {
            put(out, VowSockAddr::from_std(a));
            VOW_OK
        }
        Err(_) => status(VOW_E_INVALID_INPUT),
    }
}

/// Resolves a host name to addresses with the given port. `*out` receives an
/// array of `VowSockAddr`; its `len` is a byte count. A name with no
/// addresses is `VOW_E_NOT_FOUND`.
#[no_mangle]
pub unsafe extern "C" fn vow_net_resolve(
    host: *const u8,
    len: usize,
    port: u16,
    out: *mut VowBuf,
) -> VowStatus {
    tri!(need(out));
    let host = tri!(utf8(host, len));
    let addrs: Vec<SocketAddr> =
        tri_io!(blocking::run(|| (host, port).to_socket_addrs())).collect();
    if addrs.is_empty() {
        return status(VOW_E_NOT_FOUND);
    }
    let mut bytes = Vec::with_capacity(addrs.len() * std::mem::size_of::<VowSockAddr>());
    for a in addrs {
        let v = VowSockAddr::from_std(a);
        // SAFETY: VowSockAddr is repr(C) plain data with explicit padding.
        let raw = std::slice::from_raw_parts(
            (&v as *const VowSockAddr).cast::<u8>(),
            std::mem::size_of::<VowSockAddr>(),
        );
        bytes.extend_from_slice(raw);
    }
    put(out, VowBuf::from_vec(bytes));
    VOW_OK
}

/// Connects to `addr`, blocking the calling thread; `timeout_ms <= 0` waits
/// as long as the OS allows. The wait runs inside the blocking-call hooks, so
/// the scheduler hands off the worker. Tasks should prefer
/// `vow_tcp_connect_start`, which parks on the poller instead.
#[no_mangle]
pub unsafe extern "C" fn vow_tcp_connect(
    addr: *const VowSockAddr,
    timeout_ms: i64,
    out: *mut *mut VowTcpStream,
) -> VowStatus {
    tri!(need(out));
    let a = tri!(addr_in(addr));
    let s = tri_io!(blocking::run(|| match timeout(timeout_ms) {
        Some(t) => TcpStream::connect_timeout(&a, t),
        None => TcpStream::connect(a),
    }));
    put(out, into_handle(VowTcpStream(s)));
    VOW_OK
}

/// Starts a non-blocking connect and returns the stream at once, in
/// non-blocking mode. Register it with the poller for `VOW_POLL_WRITE`; when
/// it is writable, `vow_tcp_connect_finish` reports the outcome.
#[no_mangle]
pub unsafe extern "C" fn vow_tcp_connect_start(
    addr: *const VowSockAddr,
    out: *mut *mut VowTcpStream,
) -> VowStatus {
    tri!(need(out));
    let a = tri!(addr_in(addr));
    let sock = tri_io!(Socket::new(
        Domain::for_address(a),
        Type::STREAM,
        Some(Protocol::TCP)
    ));
    tri_io!(sock.set_nonblocking(true));
    match sock.connect(&a.into()) {
        Ok(()) => {}
        Err(e) if connect_in_progress(&e) => {}
        Err(e) => return from_io(&e),
    }
    put(out, into_handle(VowTcpStream(TcpStream::from(sock))));
    VOW_OK
}

fn connect_in_progress(e: &std::io::Error) -> bool {
    #[cfg(unix)]
    if e.raw_os_error() == Some(libc::EINPROGRESS) {
        return true;
    }
    e.kind() == std::io::ErrorKind::WouldBlock
}

/// Completes a connect begun with `vow_tcp_connect_start`: `VOW_OK` once
/// connected, `VOW_E_WOULD_BLOCK` while still in progress, or the connect's
/// error (for example `VOW_E_CONNECTION_REFUSED`). A zero-timeout poll
/// decides whether the connect has finished; the peer address alone cannot,
/// since Windows reports it while the connect is still pending.
#[no_mangle]
pub unsafe extern "C" fn vow_tcp_connect_finish(s: *mut VowTcpStream) -> VowStatus {
    let s = tri!(shared(s));
    let (writable, failed) = tri_io!(poll_connect(&s.0));
    if let Some(e) = tri_io!(s.0.take_error()) {
        return from_io(&e);
    }
    if failed {
        // Failure without a recorded error: report it as a refusal.
        return status(VOW_E_CONNECTION_REFUSED);
    }
    if writable {
        VOW_OK
    } else {
        status(VOW_E_WOULD_BLOCK)
    }
}

/// Zero-timeout poll for write readiness: (writable, error or hang-up).
#[cfg(unix)]
fn poll_connect(s: &TcpStream) -> std::io::Result<(bool, bool)> {
    use std::os::fd::AsRawFd;
    let mut fd = libc::pollfd {
        fd: s.as_raw_fd(),
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: one valid pollfd, no timeout.
    if unsafe { libc::poll(&mut fd, 1, 0) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((
        fd.revents & libc::POLLOUT != 0,
        fd.revents & (libc::POLLERR | libc::POLLHUP) != 0,
    ))
}

#[cfg(windows)]
fn poll_connect(s: &TcpStream) -> std::io::Result<(bool, bool)> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        WSAGetLastError, WSAPoll, POLLERR, POLLHUP, POLLWRNORM, WSAPOLLFD,
    };
    let mut fd = WSAPOLLFD {
        fd: s.as_raw_socket() as usize,
        events: POLLWRNORM,
        revents: 0,
    };
    // SAFETY: one valid WSAPOLLFD, no timeout.
    if unsafe { WSAPoll(&mut fd, 1, 0) } < 0 {
        return Err(std::io::Error::from_raw_os_error(unsafe {
            WSAGetLastError()
        }));
    }
    Ok((
        fd.revents & POLLWRNORM != 0,
        fd.revents & (POLLERR | POLLHUP) != 0,
    ))
}

#[no_mangle]
pub unsafe extern "C" fn vow_tcp_listen(
    addr: *const VowSockAddr,
    out: *mut *mut VowTcpListener,
) -> VowStatus {
    tri!(need(out));
    let a = tri!(addr_in(addr));
    let l = tri_io!(TcpListener::bind(a));
    put(out, into_handle(VowTcpListener(l)));
    VOW_OK
}

/// Accepts one connection. `peer` may be null. Accepted sockets are blocking.
#[no_mangle]
pub unsafe extern "C" fn vow_tcp_accept(
    l: *mut VowTcpListener,
    out: *mut *mut VowTcpStream,
    peer: *mut VowSockAddr,
) -> VowStatus {
    tri!(need(out));
    let l = tri!(shared(l));
    let (s, a) = tri_io!(l.0.accept());
    tri_io!(s.set_nonblocking(false));
    put(peer, VowSockAddr::from_std(a));
    put(out, into_handle(VowTcpStream(s)));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_tcp_listener_local_addr(
    l: *mut VowTcpListener,
    out: *mut VowSockAddr,
) -> VowStatus {
    tri!(need(out));
    let l = tri!(shared(l));
    put(out, VowSockAddr::from_std(tri_io!(l.0.local_addr())));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_tcp_listener_set_nonblocking(
    l: *mut VowTcpListener,
    on: u8,
) -> VowStatus {
    let l = tri!(shared(l));
    io_status(l.0.set_nonblocking(on != 0))
}

#[no_mangle]
pub unsafe extern "C" fn vow_tcp_listener_raw(l: *mut VowTcpListener) -> u64 {
    match l.as_ref() {
        Some(l) => raw_of(&l.0),
        None => u64::MAX,
    }
}

#[no_mangle]
pub unsafe extern "C" fn vow_tcp_listener_close(l: *mut VowTcpListener) {
    free_handle(l);
}

/// Reads up to `cap` bytes; `*n` is 0 when the peer closed its side.
#[no_mangle]
pub unsafe extern "C" fn vow_tcp_read(
    s: *mut VowTcpStream,
    dst: *mut u8,
    cap: usize,
    n: *mut usize,
) -> VowStatus {
    tri!(need(n));
    let s = tri!(shared(s));
    let dst = tri!(slice_mut(dst, cap));
    put(n, tri_io!((&s.0).read(dst)));
    VOW_OK
}

/// Writes some of `data`; `*n` is how much. For non-blocking sockets.
#[no_mangle]
pub unsafe extern "C" fn vow_tcp_write(
    s: *mut VowTcpStream,
    data: *const u8,
    len: usize,
    n: *mut usize,
) -> VowStatus {
    tri!(need(n));
    let s = tri!(shared(s));
    put(n, tri_io!((&s.0).write(tri!(slice(data, len)))));
    VOW_OK
}

/// Writes all of `data` on a blocking socket.
#[no_mangle]
pub unsafe extern "C" fn vow_tcp_write_all(
    s: *mut VowTcpStream,
    data: *const u8,
    len: usize,
) -> VowStatus {
    let s = tri!(shared(s));
    io_status((&s.0).write_all(tri!(slice(data, len))))
}

/// `how`: 0 read side, 1 write side, 2 both.
#[no_mangle]
pub unsafe extern "C" fn vow_tcp_shutdown(s: *mut VowTcpStream, how: u32) -> VowStatus {
    let s = tri!(shared(s));
    let how = match how {
        0 => Shutdown::Read,
        1 => Shutdown::Write,
        2 => Shutdown::Both,
        _ => return status(VOW_E_INVALID_INPUT),
    };
    io_status(s.0.shutdown(how))
}

#[no_mangle]
pub unsafe extern "C" fn vow_tcp_set_nonblocking(s: *mut VowTcpStream, on: u8) -> VowStatus {
    let s = tri!(shared(s));
    io_status(s.0.set_nonblocking(on != 0))
}

/// Read and write timeouts for blocking sockets; `<= 0` means none.
#[no_mangle]
pub unsafe extern "C" fn vow_tcp_set_timeouts(
    s: *mut VowTcpStream,
    read_ms: i64,
    write_ms: i64,
) -> VowStatus {
    let s = tri!(shared(s));
    tri_io!(s.0.set_read_timeout(timeout(read_ms)));
    io_status(s.0.set_write_timeout(timeout(write_ms)))
}

#[no_mangle]
pub unsafe extern "C" fn vow_tcp_set_nodelay(s: *mut VowTcpStream, on: u8) -> VowStatus {
    let s = tri!(shared(s));
    io_status(s.0.set_nodelay(on != 0))
}

#[no_mangle]
pub unsafe extern "C" fn vow_tcp_local_addr(
    s: *mut VowTcpStream,
    out: *mut VowSockAddr,
) -> VowStatus {
    tri!(need(out));
    let s = tri!(shared(s));
    put(out, VowSockAddr::from_std(tri_io!(s.0.local_addr())));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_tcp_peer_addr(
    s: *mut VowTcpStream,
    out: *mut VowSockAddr,
) -> VowStatus {
    tri!(need(out));
    let s = tri!(shared(s));
    put(out, VowSockAddr::from_std(tri_io!(s.0.peer_addr())));
    VOW_OK
}

/// Raw socket (fd or SOCKET) for registering with the poller.
#[no_mangle]
pub unsafe extern "C" fn vow_tcp_raw(s: *mut VowTcpStream) -> u64 {
    match s.as_ref() {
        Some(s) => raw_of(&s.0),
        None => u64::MAX,
    }
}

#[no_mangle]
pub unsafe extern "C" fn vow_tcp_close(s: *mut VowTcpStream) {
    free_handle(s);
}

#[no_mangle]
pub unsafe extern "C" fn vow_udp_bind(
    addr: *const VowSockAddr,
    out: *mut *mut VowUdpSocket,
) -> VowStatus {
    tri!(need(out));
    let a = tri!(addr_in(addr));
    put(out, into_handle(VowUdpSocket(tri_io!(UdpSocket::bind(a)))));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_udp_send_to(
    u: *mut VowUdpSocket,
    data: *const u8,
    len: usize,
    to: *const VowSockAddr,
    n: *mut usize,
) -> VowStatus {
    tri!(need(n));
    let u = tri!(shared(u));
    let to = tri!(addr_in(to));
    put(n, tri_io!(u.0.send_to(tri!(slice(data, len)), to)));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_udp_recv_from(
    u: *mut VowUdpSocket,
    dst: *mut u8,
    cap: usize,
    n: *mut usize,
    from: *mut VowSockAddr,
) -> VowStatus {
    tri!(need(n));
    let u = tri!(shared(u));
    let dst = tri!(slice_mut(dst, cap));
    let (got, a) = tri_io!(u.0.recv_from(dst));
    put(n, got);
    put(from, VowSockAddr::from_std(a));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_udp_local_addr(
    u: *mut VowUdpSocket,
    out: *mut VowSockAddr,
) -> VowStatus {
    tri!(need(out));
    let u = tri!(shared(u));
    put(out, VowSockAddr::from_std(tri_io!(u.0.local_addr())));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_udp_set_nonblocking(u: *mut VowUdpSocket, on: u8) -> VowStatus {
    let u = tri!(shared(u));
    io_status(u.0.set_nonblocking(on != 0))
}

#[no_mangle]
pub unsafe extern "C" fn vow_udp_set_read_timeout(u: *mut VowUdpSocket, ms: i64) -> VowStatus {
    let u = tri!(shared(u));
    io_status(u.0.set_read_timeout(timeout(ms)))
}

#[no_mangle]
pub unsafe extern "C" fn vow_udp_raw(u: *mut VowUdpSocket) -> u64 {
    match u.as_ref() {
        Some(u) => raw_of(&u.0),
        None => u64::MAX,
    }
}

#[no_mangle]
pub unsafe extern "C" fn vow_udp_close(u: *mut VowUdpSocket) {
    free_handle(u);
}

#[cfg(unix)]
#[doc(hidden)]
pub fn raw_of<T: std::os::fd::AsRawFd>(s: &T) -> u64 {
    s.as_raw_fd() as u64
}

#[cfg(windows)]
#[doc(hidden)]
pub fn raw_of<T: std::os::windows::io::AsRawSocket>(s: &T) -> u64 {
    s.as_raw_socket()
}
