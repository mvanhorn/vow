//! TCP, UDP, name resolution and the poller through the C ABI.

#![allow(improper_ctypes)]

mod common;

use common::*;
use vow_platform as _;
use vow_platform::net::{VowSockAddr, VowTcpListener, VowTcpStream, VowUdpSocket};
use vow_platform::poll::{VowPollEvent, VowPoller};

extern "C" {
    fn vow_net_parse_addr(t: *const u8, len: usize, out: *mut VowSockAddr) -> i32;
    fn vow_net_resolve(h: *const u8, len: usize, port: u16, out: *mut VowBuf) -> i32;
    fn vow_tcp_connect(a: *const VowSockAddr, timeout_ms: i64, out: *mut *mut VowTcpStream) -> i32;
    fn vow_tcp_listen(a: *const VowSockAddr, out: *mut *mut VowTcpListener) -> i32;
    fn vow_tcp_accept(
        l: *mut VowTcpListener,
        out: *mut *mut VowTcpStream,
        peer: *mut VowSockAddr,
    ) -> i32;
    fn vow_tcp_listener_local_addr(l: *mut VowTcpListener, out: *mut VowSockAddr) -> i32;
    fn vow_tcp_listener_set_nonblocking(l: *mut VowTcpListener, on: u8) -> i32;
    fn vow_tcp_listener_raw(l: *mut VowTcpListener) -> u64;
    fn vow_tcp_listener_close(l: *mut VowTcpListener);
    fn vow_tcp_read(s: *mut VowTcpStream, dst: *mut u8, cap: usize, n: *mut usize) -> i32;
    fn vow_tcp_write(s: *mut VowTcpStream, d: *const u8, len: usize, n: *mut usize) -> i32;
    fn vow_tcp_write_all(s: *mut VowTcpStream, d: *const u8, len: usize) -> i32;
    fn vow_tcp_shutdown(s: *mut VowTcpStream, how: u32) -> i32;
    fn vow_tcp_set_nonblocking(s: *mut VowTcpStream, on: u8) -> i32;
    fn vow_tcp_set_timeouts(s: *mut VowTcpStream, r: i64, w: i64) -> i32;
    fn vow_tcp_set_nodelay(s: *mut VowTcpStream, on: u8) -> i32;
    fn vow_tcp_local_addr(s: *mut VowTcpStream, out: *mut VowSockAddr) -> i32;
    fn vow_tcp_peer_addr(s: *mut VowTcpStream, out: *mut VowSockAddr) -> i32;
    fn vow_tcp_raw(s: *mut VowTcpStream) -> u64;
    fn vow_tcp_close(s: *mut VowTcpStream);
    fn vow_udp_bind(a: *const VowSockAddr, out: *mut *mut VowUdpSocket) -> i32;
    fn vow_udp_send_to(
        u: *mut VowUdpSocket,
        d: *const u8,
        len: usize,
        to: *const VowSockAddr,
        n: *mut usize,
    ) -> i32;
    fn vow_udp_recv_from(
        u: *mut VowUdpSocket,
        dst: *mut u8,
        cap: usize,
        n: *mut usize,
        from: *mut VowSockAddr,
    ) -> i32;
    fn vow_udp_local_addr(u: *mut VowUdpSocket, out: *mut VowSockAddr) -> i32;
    fn vow_udp_set_read_timeout(u: *mut VowUdpSocket, ms: i64) -> i32;
    fn vow_udp_set_nonblocking(u: *mut VowUdpSocket, on: u8) -> i32;
    fn vow_udp_raw(u: *mut VowUdpSocket) -> u64;
    fn vow_udp_close(u: *mut VowUdpSocket);
    fn vow_poller_new(out: *mut *mut VowPoller) -> i32;
    fn vow_poller_add(p: *mut VowPoller, raw: u64, key: u64, interest: u32) -> i32;
    fn vow_poller_modify(p: *mut VowPoller, raw: u64, key: u64, interest: u32) -> i32;
    fn vow_poller_delete(p: *mut VowPoller, raw: u64) -> i32;
    fn vow_poller_wait(
        p: *mut VowPoller,
        t: i64,
        out: *mut VowPollEvent,
        cap: usize,
        n: *mut usize,
    ) -> i32;
    fn vow_poller_notify(p: *mut VowPoller) -> i32;
    fn vow_poller_free(p: *mut VowPoller);
}

const OK: i32 = 0;
const NOT_FOUND: i32 = 1;
const INVALID_INPUT: i32 = 4;
const TIMED_OUT: i32 = 5;
const CONNECTION_REFUSED: i32 = 6;
const WOULD_BLOCK: i32 = 10;

fn addr(s: &str) -> VowSockAddr {
    let mut a = VowSockAddr::default();
    assert_eq!(
        unsafe { vow_net_parse_addr(s.as_ptr(), s.len(), &mut a) },
        OK,
        "{s}"
    );
    a
}

fn listen_local() -> (*mut VowTcpListener, VowSockAddr) {
    let mut l = std::ptr::null_mut();
    assert_eq!(unsafe { vow_tcp_listen(&addr("127.0.0.1:0"), &mut l) }, OK);
    let mut a = VowSockAddr::default();
    assert_eq!(unsafe { vow_tcp_listener_local_addr(l, &mut a) }, OK);
    assert_ne!(a.port, 0);
    (l, a)
}

#[test]
fn parse_and_resolve() {
    let a = addr("[::1]:8080");
    assert_eq!((a.family, a.port, a.ip[15]), (6, 8080, 1));
    let b = addr("10.1.2.3:9");
    assert_eq!((b.family, &b.ip[..4]), (4, &[10u8, 1, 2, 3][..]));
    let mut out = VowSockAddr::default();
    assert_eq!(
        unsafe { vow_net_parse_addr(b"nope".as_ptr(), 4, &mut out) },
        INVALID_INPUT
    );
    let mut buf = VowBuf::EMPTY;
    let host = "localhost";
    assert_eq!(
        unsafe { vow_net_resolve(host.as_ptr(), host.len(), 443, &mut buf) },
        OK
    );
    let bytes = take(buf);
    let n = bytes.len() / std::mem::size_of::<VowSockAddr>();
    assert!(n >= 1);
    assert_eq!(bytes.len() % std::mem::size_of::<VowSockAddr>(), 0);
    let first: VowSockAddr = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast()) };
    assert_eq!(first.port, 443);
    let bad = "no-such-host.invalid";
    let mut buf = VowBuf::EMPTY;
    let st = unsafe { vow_net_resolve(bad.as_ptr(), bad.len(), 1, &mut buf) };
    assert_ne!(st, OK, "an unknown host is an error value");
    let _ = NOT_FOUND;
}

#[test]
fn tcp_echo_blocking() {
    let (l, a) = listen_local();
    struct P(*mut VowTcpListener);
    unsafe impl Send for P {}
    let lp = P(l);
    let server = std::thread::spawn(move || unsafe {
        let lp = lp;
        let mut s = std::ptr::null_mut();
        let mut peer = VowSockAddr::default();
        assert_eq!(vow_tcp_accept(lp.0, &mut s, &mut peer), OK);
        assert_eq!(peer.family, 4);
        let mut buf = [0u8; 64];
        let mut total = Vec::new();
        loop {
            let mut n = 0;
            assert_eq!(vow_tcp_read(s, buf.as_mut_ptr(), buf.len(), &mut n), OK);
            if n == 0 {
                break;
            }
            total.extend_from_slice(&buf[..n]);
        }
        assert_eq!(vow_tcp_write_all(s, total.as_ptr(), total.len()), OK);
        vow_tcp_close(s);
        vow_tcp_listener_close(lp.0);
    });
    unsafe {
        let mut c = std::ptr::null_mut();
        assert_eq!(vow_tcp_connect(&a, 5000, &mut c), OK);
        assert_eq!(vow_tcp_set_nodelay(c, 1), OK);
        assert_eq!(vow_tcp_set_timeouts(c, 5000, 5000), OK);
        let mut la = VowSockAddr::default();
        let mut pa = VowSockAddr::default();
        assert_eq!(vow_tcp_local_addr(c, &mut la), OK);
        assert_eq!(vow_tcp_peer_addr(c, &mut pa), OK);
        assert_eq!(pa, a);
        let msg = b"hello over tcp";
        assert_eq!(vow_tcp_write_all(c, msg.as_ptr(), msg.len()), OK);
        assert_eq!(vow_tcp_shutdown(c, 1), OK);
        let mut got = Vec::new();
        let mut buf = [0u8; 64];
        loop {
            let mut n = 0;
            assert_eq!(vow_tcp_read(c, buf.as_mut_ptr(), buf.len(), &mut n), OK);
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(got, msg);
        assert_eq!(vow_tcp_shutdown(c, 7), INVALID_INPUT);
        vow_tcp_close(c);
    }
    server.join().unwrap();
}

#[test]
fn connect_refused_and_read_timeout_are_error_values() {
    let (l, a) = listen_local();
    unsafe {
        // A connection the listener never serves: reads time out.
        let mut c = std::ptr::null_mut();
        assert_eq!(vow_tcp_connect(&a, 5000, &mut c), OK);
        assert_eq!(vow_tcp_set_timeouts(c, 50, 0), OK);
        let mut buf = [0u8; 8];
        let mut n = 0;
        let st = vow_tcp_read(c, buf.as_mut_ptr(), 8, &mut n);
        assert!(st == TIMED_OUT || st == WOULD_BLOCK, "got {st}");
        vow_tcp_close(c);
        vow_tcp_listener_close(l);
        // The port is now closed.
        let st = vow_tcp_connect(&a, 2000, &mut c);
        assert!(st == CONNECTION_REFUSED || st == TIMED_OUT, "got {st}");
    }
}

#[test]
fn poller_drives_nonblocking_sockets() {
    let (l, a) = listen_local();
    unsafe {
        let mut p = std::ptr::null_mut();
        assert_eq!(vow_poller_new(&mut p), OK);
        assert_eq!(vow_tcp_listener_set_nonblocking(l, 1), OK);
        let mut s = std::ptr::null_mut();
        assert_eq!(vow_tcp_accept(l, &mut s, std::ptr::null_mut()), WOULD_BLOCK);
        assert_eq!(vow_poller_add(p, vow_tcp_listener_raw(l), 1, 1), OK);
        let mut c = std::ptr::null_mut();
        assert_eq!(vow_tcp_connect(&a, 5000, &mut c), OK);
        let mut evs = [VowPollEvent::default(); 8];
        let mut n = 0;
        assert_eq!(vow_poller_wait(p, 5000, evs.as_mut_ptr(), 8, &mut n), OK);
        assert_eq!(n, 1);
        assert_eq!((evs[0].key, evs[0].readable), (1, 1));
        assert_eq!(vow_tcp_accept(l, &mut s, std::ptr::null_mut()), OK);
        assert_eq!(vow_poller_delete(p, vow_tcp_listener_raw(l)), OK);
        // Server side non-blocking read parks on the poller until data comes.
        assert_eq!(vow_tcp_set_nonblocking(s, 1), OK);
        let mut buf = [0u8; 16];
        let mut got = 0;
        assert_eq!(vow_tcp_read(s, buf.as_mut_ptr(), 16, &mut got), WOULD_BLOCK);
        assert_eq!(vow_poller_add(p, vow_tcp_raw(s), 2, 1), OK);
        assert_eq!(vow_poller_wait(p, 0, evs.as_mut_ptr(), 8, &mut n), OK);
        assert_eq!(n, 0, "nothing ready yet");
        let mut wrote = 0;
        assert_eq!(vow_tcp_write(c, b"abc".as_ptr(), 3, &mut wrote), OK);
        assert_eq!(wrote, 3);
        assert_eq!(vow_poller_wait(p, 5000, evs.as_mut_ptr(), 8, &mut n), OK);
        assert_eq!((n, evs[0].key), (1, 2));
        assert_eq!(vow_tcp_read(s, buf.as_mut_ptr(), 16, &mut got), OK);
        assert_eq!(&buf[..got], b"abc");
        // One-shot: no new event until re-armed.
        assert_eq!(vow_tcp_write(c, b"d".as_ptr(), 1, &mut wrote), OK);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(vow_poller_wait(p, 0, evs.as_mut_ptr(), 8, &mut n), OK);
        assert_eq!(n, 0);
        assert_eq!(vow_poller_modify(p, vow_tcp_raw(s), 3, 1 | 2), OK);
        assert_eq!(vow_poller_wait(p, 5000, evs.as_mut_ptr(), 8, &mut n), OK);
        // kqueue reports read and write readiness as separate events.
        assert!((1..=2).contains(&n));
        assert!(evs[..n].iter().all(|e| e.key == 3));
        assert!(evs[..n].iter().any(|e| e.readable == 1));
        assert_eq!(vow_poller_delete(p, vow_tcp_raw(s)), OK);
        vow_tcp_close(s);
        vow_tcp_close(c);
        vow_tcp_listener_close(l);
        vow_poller_free(p);
    }
}

#[test]
fn poller_notify_wakes_a_waiting_thread() {
    unsafe {
        let mut p = std::ptr::null_mut();
        assert_eq!(vow_poller_new(&mut p), OK);
        struct P(*mut VowPoller);
        unsafe impl Send for P {}
        let pp = P(p);
        let t = std::thread::spawn(move || {
            let pp = pp;
            std::thread::sleep(std::time::Duration::from_millis(30));
            vow_poller_notify(pp.0)
        });
        let start = std::time::Instant::now();
        let mut evs = [VowPollEvent::default(); 4];
        let mut n = 99;
        assert_eq!(vow_poller_wait(p, -1, evs.as_mut_ptr(), 4, &mut n), OK);
        assert_eq!(n, 0);
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(t.join().unwrap(), OK);
        vow_poller_free(p);
    }
}

#[test]
fn udp_round_trip() {
    unsafe {
        let mut a = std::ptr::null_mut();
        let mut b = std::ptr::null_mut();
        assert_eq!(vow_udp_bind(&addr("127.0.0.1:0"), &mut a), OK);
        assert_eq!(vow_udp_bind(&addr("127.0.0.1:0"), &mut b), OK);
        let mut ba = VowSockAddr::default();
        assert_eq!(vow_udp_local_addr(b, &mut ba), OK);
        assert_eq!(vow_udp_set_read_timeout(b, 5000), OK);
        let mut n = 0;
        assert_eq!(vow_udp_send_to(a, b"dgram".as_ptr(), 5, &ba, &mut n), OK);
        assert_eq!(n, 5);
        let mut buf = [0u8; 32];
        let mut from = VowSockAddr::default();
        assert_eq!(
            vow_udp_recv_from(b, buf.as_mut_ptr(), 32, &mut n, &mut from),
            OK
        );
        assert_eq!(&buf[..n], b"dgram");
        assert_eq!(from.family, 4);
        assert_eq!(vow_udp_set_nonblocking(b, 1), OK);
        assert_eq!(
            vow_udp_recv_from(b, buf.as_mut_ptr(), 32, &mut n, &mut from),
            WOULD_BLOCK
        );
        assert_ne!(vow_udp_raw(b), u64::MAX);
        vow_udp_close(a);
        vow_udp_close(b);
    }
}

extern "C" {
    fn vow_tcp_connect_start(a: *const VowSockAddr, out: *mut *mut VowTcpStream) -> i32;
    fn vow_tcp_connect_finish(s: *mut VowTcpStream) -> i32;
}

/// Drives a non-blocking connect to completion through the poller.
unsafe fn finish_connect(p: *mut VowPoller, s: *mut VowTcpStream) -> i32 {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut evs = [VowPollEvent::default(); 4];
    loop {
        let st = vow_tcp_connect_finish(s);
        if st != WOULD_BLOCK || std::time::Instant::now() > deadline {
            let _ = vow_poller_delete(p, vow_tcp_raw(s));
            return st;
        }
        if vow_poller_modify(p, vow_tcp_raw(s), 9, 2) != OK {
            assert_eq!(vow_poller_add(p, vow_tcp_raw(s), 9, 2), OK);
        }
        let mut n = 0;
        assert_eq!(vow_poller_wait(p, 1000, evs.as_mut_ptr(), 4, &mut n), OK);
    }
}

// Review finding 6: connect does not block the calling worker.
#[test]
fn nonblocking_connect_completes_through_the_poller() {
    let (l, a) = listen_local();
    unsafe {
        let mut p = std::ptr::null_mut();
        assert_eq!(vow_poller_new(&mut p), OK);
        let mut c = std::ptr::null_mut();
        assert_eq!(vow_tcp_connect_start(&a, &mut c), OK);
        assert_eq!(finish_connect(p, c), OK);
        let mut s = std::ptr::null_mut();
        assert_eq!(vow_tcp_accept(l, &mut s, std::ptr::null_mut()), OK);
        let mut w = 0;
        let st = vow_tcp_write(c, b"x".as_ptr(), 1, &mut w);
        assert!(st == OK && w == 1, "socket is connected: {st}");
        let mut buf = [0u8; 4];
        let mut n = 0;
        assert_eq!(vow_tcp_read(s, buf.as_mut_ptr(), 4, &mut n), OK);
        assert_eq!(&buf[..n], b"x");
        vow_tcp_close(s);
        vow_tcp_close(c);
        vow_tcp_listener_close(l);

        // A port bound but never listened on refuses connections, and
        // nothing else can take it while it stays bound.
        let hold =
            socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
        hold.bind(
            &"127.0.0.1:0"
                .parse::<std::net::SocketAddr>()
                .unwrap()
                .into(),
        )
        .unwrap();
        let port = hold.local_addr().unwrap().as_socket().unwrap().port();
        let a = addr(&format!("127.0.0.1:{port}"));
        let mut c = std::ptr::null_mut();
        let st = vow_tcp_connect_start(&a, &mut c);
        if st == OK {
            let st = finish_connect(p, c);
            // Some macOS hosts silently drop SYNs to closed ports
            // (net.inet.tcp.blackhole), so the connect is still pending at
            // the deadline there instead of refused.
            let pending_ok = cfg!(target_os = "macos") && st == WOULD_BLOCK;
            assert!(
                st == CONNECTION_REFUSED || st == TIMED_OUT || pending_ok,
                "got {st}"
            );
            vow_tcp_close(c);
        } else {
            assert_eq!(st, CONNECTION_REFUSED);
        }
        drop(hold);
        vow_poller_free(p);
    }
}

// Review finding 4: readiness beyond `cap` is kept for the next wait, so a
// one-shot registration is never lost.
#[test]
fn poller_keeps_events_beyond_cap() {
    let (l, a) = listen_local();
    unsafe {
        let mut p = std::ptr::null_mut();
        assert_eq!(vow_poller_new(&mut p), OK);
        let mut pairs = Vec::new();
        for key in [11u64, 12] {
            let mut c = std::ptr::null_mut();
            assert_eq!(vow_tcp_connect(&a, 5000, &mut c), OK);
            let mut s = std::ptr::null_mut();
            assert_eq!(vow_tcp_accept(l, &mut s, std::ptr::null_mut()), OK);
            let mut w = 0;
            assert_eq!(vow_tcp_write(c, b"r".as_ptr(), 1, &mut w), OK);
            pairs.push((c, s, key));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        for &(_, s, key) in &pairs {
            assert_eq!(vow_poller_add(p, vow_tcp_raw(s), key, 1), OK);
        }
        let mut seen = Vec::new();
        let mut ev = [VowPollEvent::default(); 1];
        for _ in 0..2 {
            let mut n = 0;
            assert_eq!(vow_poller_wait(p, 2000, ev.as_mut_ptr(), 1, &mut n), OK);
            assert_eq!(n, 1, "second socket's readiness was dropped");
            seen.push(ev[0].key);
        }
        seen.sort();
        assert_eq!(seen, vec![11, 12]);
        let mut n = 0;
        assert_eq!(
            vow_poller_wait(p, 0, ev.as_mut_ptr(), 0, &mut n),
            INVALID_INPUT
        );
        for (c, s, _) in pairs {
            vow_tcp_close(c);
            vow_tcp_close(s);
        }
        vow_tcp_listener_close(l);
        vow_poller_free(p);
    }
}

// Review finding 2: one poller used from several threads at once.
#[test]
fn poller_is_safe_to_share_between_threads() {
    unsafe {
        let mut p = std::ptr::null_mut();
        assert_eq!(vow_poller_new(&mut p), OK);
        #[derive(Clone, Copy)]
        struct P(*mut VowPoller);
        unsafe impl Send for P {}
        let pp = P(p);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let waiters: Vec<_> = (0..4)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    let pp = pp;
                    let mut evs = [VowPollEvent::default(); 4];
                    while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                        let mut n = 0;
                        assert_eq!(vow_poller_wait(pp.0, 10, evs.as_mut_ptr(), 4, &mut n), OK);
                    }
                })
            })
            .collect();
        for _ in 0..200 {
            assert_eq!(vow_poller_notify(p), OK);
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        for _ in 0..4 {
            assert_eq!(vow_poller_notify(p), OK);
        }
        for w in waiters {
            w.join().unwrap();
        }
        vow_poller_free(p);
    }
}

// Review finding 7: a null required output is rejected before a socket is
// opened, and a bad (pointer, length) pair is invalid input.
#[test]
fn null_outputs_and_bad_slices_are_invalid_input() {
    unsafe {
        let a = addr("127.0.0.1:0");
        assert_eq!(vow_tcp_listen(&a, std::ptr::null_mut()), INVALID_INPUT);
        assert_eq!(vow_udp_bind(&a, std::ptr::null_mut()), INVALID_INPUT);
        assert_eq!(
            vow_tcp_connect_start(&a, std::ptr::null_mut()),
            INVALID_INPUT
        );
        let mut p = std::ptr::null_mut();
        assert_eq!(vow_poller_new(std::ptr::null_mut()), INVALID_INPUT);
        assert_eq!(vow_poller_new(&mut p), OK);
        let mut n = 0;
        assert_eq!(
            vow_poller_wait(p, 0, std::ptr::null_mut(), 4, &mut n),
            INVALID_INPUT
        );
        vow_poller_free(p);
        let mut out = VowSockAddr::default();
        assert_eq!(
            vow_net_parse_addr(std::ptr::null(), 5, &mut out),
            INVALID_INPUT
        );
        assert_eq!(
            vow_net_parse_addr(b"x".as_ptr(), usize::MAX, &mut out),
            INVALID_INPUT
        );
        let (l, la) = listen_local();
        let mut c = std::ptr::null_mut();
        assert_eq!(vow_tcp_connect(&la, 5000, &mut c), OK);
        let mut w = 0;
        assert_eq!(vow_tcp_write(c, std::ptr::null(), 3, &mut w), INVALID_INPUT);
        assert_eq!(
            vow_tcp_write(c, b"abc".as_ptr(), 3, std::ptr::null_mut()),
            INVALID_INPUT
        );
        assert_eq!(vow_tcp_write(c, std::ptr::null(), 0, &mut w), OK);
        assert_eq!(w, 0);
        vow_tcp_close(c);
        vow_tcp_listener_close(l);
    }
}
