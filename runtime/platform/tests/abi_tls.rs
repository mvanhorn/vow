//! TLS through the C ABI, against a local server. `tests/data` holds a test
//! CA and a `localhost` certificate it signed (P-256, valid until 2126). The
//! private key is for these tests only.

#![allow(improper_ctypes)]

mod common;

use common::*;
use vow_platform as _;
use vow_platform::net::{VowSockAddr, VowTcpListener, VowTcpStream};
use vow_platform::tls::{VowTls, VowTlsClientConfig, VowTlsServerConfig};

extern "C" {
    fn vow_net_parse_addr(t: *const u8, len: usize, out: *mut VowSockAddr) -> i32;
    fn vow_tcp_connect(a: *const VowSockAddr, timeout_ms: i64, out: *mut *mut VowTcpStream) -> i32;
    fn vow_tcp_listen(a: *const VowSockAddr, out: *mut *mut VowTcpListener) -> i32;
    fn vow_tcp_accept(
        l: *mut VowTcpListener,
        out: *mut *mut VowTcpStream,
        peer: *mut VowSockAddr,
    ) -> i32;
    fn vow_tcp_listener_local_addr(l: *mut VowTcpListener, out: *mut VowSockAddr) -> i32;
    fn vow_tcp_listener_close(l: *mut VowTcpListener);
    fn vow_tls_client_config_new(
        roots: VowStr,
        alpn: VowStr,
        out: *mut *mut VowTlsClientConfig,
    ) -> i32;
    fn vow_tls_client_config_free(c: *mut VowTlsClientConfig);
    fn vow_tls_server_config_new(
        chain: VowStr,
        key: VowStr,
        alpn: VowStr,
        out: *mut *mut VowTlsServerConfig,
    ) -> i32;
    fn vow_tls_server_config_free(c: *mut VowTlsServerConfig);
    fn vow_tls_connect(
        cfg: *mut VowTlsClientConfig,
        tcp: *mut VowTcpStream,
        name: VowStr,
        out: *mut *mut VowTls,
    ) -> i32;
    fn vow_tls_accept(
        cfg: *mut VowTlsServerConfig,
        tcp: *mut VowTcpStream,
        out: *mut *mut VowTls,
    ) -> i32;
    fn vow_tls_read(t: *mut VowTls, dst: *mut u8, cap: usize, n: *mut usize) -> i32;
    fn vow_tls_write(t: *mut VowTls, d: *const u8, len: usize, n: *mut usize) -> i32;
    fn vow_tls_alpn(t: *mut VowTls, out: *mut VowBuf) -> i32;
    fn vow_tls_raw(t: *mut VowTls) -> u64;
    fn vow_tls_close(t: *mut VowTls);
}

const OK: i32 = 0;
const INVALID_INPUT: i32 = 4;
const TLS: i32 = 12;

const CA: &str = include_str!("data/ca.pem");
const CERT: &str = include_str!("data/server.pem");
const KEY: &str = include_str!("data/server.key");

struct Send_<T>(T);
unsafe impl<T> Send for Send_<T> {}

/// Starts a one-connection TLS echo server; returns its address.
fn server(expect_handshake_ok: bool) -> (VowSockAddr, std::thread::JoinHandle<()>) {
    unsafe {
        let mut a = VowSockAddr::default();
        let s = "127.0.0.1:0";
        assert_eq!(vow_net_parse_addr(s.as_ptr(), s.len(), &mut a), OK);
        let mut l = std::ptr::null_mut();
        assert_eq!(vow_tcp_listen(&a, &mut l), OK);
        assert_eq!(vow_tcp_listener_local_addr(l, &mut a), OK);
        let mut cfg = std::ptr::null_mut();
        assert_eq!(
            vow_tls_server_config_new(vs(CERT), vs(KEY), vs("h2,http/1.1"), &mut cfg),
            OK
        );
        let state = Send_((l, cfg));
        let h = std::thread::spawn(move || {
            let state = state;
            let (l, cfg) = state.0;
            let mut tcp = std::ptr::null_mut();
            assert_eq!(vow_tcp_accept(l, &mut tcp, std::ptr::null_mut()), OK);
            let mut t = std::ptr::null_mut();
            let st = vow_tls_accept(cfg, tcp, &mut t);
            if expect_handshake_ok {
                assert_eq!(st, OK);
                let mut buf = [0u8; 256];
                let mut n = 0;
                assert_eq!(vow_tls_read(t, buf.as_mut_ptr(), buf.len(), &mut n), OK);
                let mut w = 0;
                assert_eq!(vow_tls_write(t, buf.as_ptr(), n, &mut w), OK);
                assert_eq!(w, n);
                vow_tls_close(t);
            } else {
                assert_ne!(st, OK);
            }
            vow_tls_server_config_free(cfg);
            vow_tcp_listener_close(l);
        });
        (a, h)
    }
}

#[test]
fn tls_round_trip_with_alpn() {
    let (a, h) = server(true);
    unsafe {
        let mut cfg = std::ptr::null_mut();
        assert_eq!(vow_tls_client_config_new(vs(CA), vs("h2"), &mut cfg), OK);
        let mut tcp = std::ptr::null_mut();
        assert_eq!(vow_tcp_connect(&a, 5000, &mut tcp), OK);
        let mut t = std::ptr::null_mut();
        assert_eq!(vow_tls_connect(cfg, tcp, vs("localhost"), &mut t), OK);
        let mut alpn = VowBuf::EMPTY;
        assert_eq!(vow_tls_alpn(t, &mut alpn), OK);
        assert_eq!(take_str(alpn), "h2");
        assert_ne!(vow_tls_raw(t), u64::MAX);
        let msg = b"secret hello";
        let mut w = 0;
        assert_eq!(vow_tls_write(t, msg.as_ptr(), msg.len(), &mut w), OK);
        assert_eq!(w, msg.len());
        let mut buf = [0u8; 64];
        let mut n = 0;
        assert_eq!(vow_tls_read(t, buf.as_mut_ptr(), buf.len(), &mut n), OK);
        assert_eq!(&buf[..n], msg);
        // The server sent close_notify: end of stream.
        assert_eq!(vow_tls_read(t, buf.as_mut_ptr(), buf.len(), &mut n), OK);
        assert_eq!(n, 0);
        vow_tls_close(t);
        vow_tls_client_config_free(cfg);
    }
    h.join().unwrap();
}

#[test]
fn untrusted_certificate_is_a_tls_error_value() {
    let (a, h) = server(false);
    unsafe {
        // Only the bundled public roots: the test CA is not trusted.
        let mut cfg = std::ptr::null_mut();
        assert_eq!(vow_tls_client_config_new(vs(""), vs(""), &mut cfg), OK);
        let mut tcp = std::ptr::null_mut();
        assert_eq!(vow_tcp_connect(&a, 5000, &mut tcp), OK);
        let mut t = std::ptr::null_mut();
        assert_eq!(vow_tls_connect(cfg, tcp, vs("localhost"), &mut t), TLS);
        assert!(t.is_null());
        vow_tls_client_config_free(cfg);
    }
    h.join().unwrap();
}

#[test]
fn wrong_host_name_is_a_tls_error_value() {
    let (a, h) = server(false);
    unsafe {
        let mut cfg = std::ptr::null_mut();
        assert_eq!(vow_tls_client_config_new(vs(CA), vs(""), &mut cfg), OK);
        let mut tcp = std::ptr::null_mut();
        assert_eq!(vow_tcp_connect(&a, 5000, &mut tcp), OK);
        let mut t = std::ptr::null_mut();
        assert_eq!(vow_tls_connect(cfg, tcp, vs("example.com"), &mut t), TLS);
        vow_tls_client_config_free(cfg);
    }
    h.join().unwrap();
}

#[test]
fn bad_pem_is_invalid_input() {
    unsafe {
        let mut s = std::ptr::null_mut();
        assert_eq!(
            vow_tls_server_config_new(vs("not pem"), vs(KEY), vs(""), &mut s),
            INVALID_INPUT
        );
        assert_eq!(
            vow_tls_server_config_new(vs(CERT), vs("nope"), vs(""), &mut s),
            INVALID_INPUT
        );
    }
}

extern "C" {
    fn vow_tcp_set_nonblocking(s: *mut VowTcpStream, on: u8) -> i32;
    fn vow_tcp_connect_start(a: *const VowSockAddr, out: *mut *mut VowTcpStream) -> i32;
    fn vow_tcp_connect_finish(s: *mut VowTcpStream) -> i32;
    fn vow_tls_client_start(
        cfg: *mut VowTlsClientConfig,
        tcp: *mut VowTcpStream,
        name: VowStr,
        out: *mut *mut VowTls,
    ) -> i32;
    fn vow_tls_server_start(
        cfg: *mut VowTlsServerConfig,
        tcp: *mut VowTcpStream,
        out: *mut *mut VowTls,
    ) -> i32;
    fn vow_tls_handshake(t: *mut VowTls) -> i32;
    fn vow_tls_interest(t: *mut VowTls) -> u32;
    fn vow_tls_flush(t: *mut VowTls) -> i32;
}

const WOULD_BLOCK: i32 = 10;

/// A connected pair of non-blocking TLS streams whose handshake was driven
/// on this one thread, alternating between the two ends.
unsafe fn nonblocking_pair() -> (*mut VowTls, *mut VowTls, Vec<*mut ()>) {
    let mut a = VowSockAddr::default();
    let s = "127.0.0.1:0";
    assert_eq!(vow_net_parse_addr(s.as_ptr(), s.len(), &mut a), OK);
    let mut l = std::ptr::null_mut();
    assert_eq!(vow_tcp_listen(&a, &mut l), OK);
    assert_eq!(vow_tcp_listener_local_addr(l, &mut a), OK);
    let mut c = std::ptr::null_mut();
    assert_eq!(vow_tcp_connect_start(&a, &mut c), OK);
    let mut s = std::ptr::null_mut();
    assert_eq!(vow_tcp_accept(l, &mut s, std::ptr::null_mut()), OK);
    vow_tcp_listener_close(l);
    while vow_tcp_connect_finish(c) == WOULD_BLOCK {
        std::thread::yield_now();
    }
    assert_eq!(vow_tcp_set_nonblocking(s, 1), OK);
    let mut ccfg = std::ptr::null_mut();
    assert_eq!(vow_tls_client_config_new(vs(CA), vs("h2"), &mut ccfg), OK);
    let mut scfg = std::ptr::null_mut();
    assert_eq!(
        vow_tls_server_config_new(vs(CERT), vs(KEY), vs("h2"), &mut scfg),
        OK
    );
    let mut ct = std::ptr::null_mut();
    let mut st = std::ptr::null_mut();
    assert_eq!(vow_tls_client_start(ccfg, c, vs("localhost"), &mut ct), OK);
    assert_eq!(vow_tls_server_start(scfg, s, &mut st), OK);
    assert_ne!(vow_tls_interest(ct), 0);
    let (mut cdone, mut sdone) = (false, false);
    for _ in 0..100_000 {
        if !cdone {
            match vow_tls_handshake(ct) {
                OK => cdone = true,
                WOULD_BLOCK => {}
                e => panic!("client handshake {e}"),
            }
        }
        if !sdone {
            match vow_tls_handshake(st) {
                OK => sdone = true,
                WOULD_BLOCK => {}
                e => panic!("server handshake {e}"),
            }
        }
        if cdone && sdone {
            break;
        }
        std::thread::yield_now();
    }
    assert!(cdone && sdone, "handshake did not finish");
    let mut alpn = VowBuf::EMPTY;
    assert_eq!(vow_tls_alpn(ct, &mut alpn), OK);
    assert_eq!(take_str(alpn), "h2");
    (ct, st, vec![ccfg.cast(), scfg.cast()])
}

// Review finding 6: the handshake is resumable on non-blocking sockets.
#[test]
fn handshake_is_resumable_on_one_thread() {
    unsafe {
        let (ct, st, cfgs) = nonblocking_pair();
        let msg = b"no threads needed";
        let mut w = 0;
        assert_eq!(vow_tls_write(ct, msg.as_ptr(), msg.len(), &mut w), OK);
        assert_eq!(w, msg.len());
        let mut buf = [0u8; 64];
        let mut got = Vec::new();
        for _ in 0..100_000 {
            let mut n = 0;
            match vow_tls_read(st, buf.as_mut_ptr(), buf.len(), &mut n) {
                OK => got.extend_from_slice(&buf[..n]),
                WOULD_BLOCK => std::thread::yield_now(),
                e => panic!("read {e}"),
            }
            if got.len() == msg.len() {
                break;
            }
        }
        assert_eq!(got, msg);
        vow_tls_close(ct);
        vow_tls_close(st);
        vow_tls_client_config_free(cfgs[0].cast());
        vow_tls_server_config_free(cfgs[1].cast());
    }
}

// Review finding 6: a non-blocking write reports exactly the plaintext it
// took, so retrying the rest never sends a byte twice.
#[test]
fn nonblocking_write_never_duplicates_bytes() {
    unsafe {
        let (ct, st, cfgs) = nonblocking_pair();
        let data: Vec<u8> = (0..4u32 << 20).map(|i| (i % 251) as u8).collect();
        let mut sent = 0usize;
        let mut received = Vec::with_capacity(data.len());
        let mut buf = vec![0u8; 64 * 1024];
        let mut blocked = 0;
        while received.len() < data.len() {
            if sent < data.len() {
                let mut w = 0;
                match vow_tls_write(ct, data[sent..].as_ptr(), data.len() - sent, &mut w) {
                    OK => {}
                    WOULD_BLOCK => {
                        assert_eq!(w, 0);
                        blocked += 1;
                    }
                    e => panic!("write {e}"),
                }
                sent += w;
            } else {
                let f = vow_tls_flush(ct);
                assert!(f == OK || f == WOULD_BLOCK, "flush {f}");
            }
            // Drain only now and then, so the socket fills up.
            if blocked > 0 || sent == data.len() {
                let mut n = 0;
                match vow_tls_read(st, buf.as_mut_ptr(), buf.len(), &mut n) {
                    OK => received.extend_from_slice(&buf[..n]),
                    WOULD_BLOCK => {}
                    e => panic!("read {e}"),
                }
            }
        }
        assert!(blocked > 0, "the socket never filled up");
        assert_eq!(sent, data.len());
        assert!(received == data, "stream corrupted or duplicated");
        vow_tls_close(ct);
        vow_tls_close(st);
        vow_tls_client_config_free(cfgs[0].cast());
        vow_tls_server_config_free(cfgs[1].cast());
    }
}

// Review finding 10: ALPN names are 1 to 255 bytes.
#[test]
fn oversized_alpn_is_invalid_input() {
    unsafe {
        let long = "a".repeat(256);
        let ok = "a".repeat(255);
        let mut c = std::ptr::null_mut();
        assert_eq!(
            vow_tls_client_config_new(vs(""), vs(&long), &mut c),
            INVALID_INPUT
        );
        let mut s = std::ptr::null_mut();
        assert_eq!(
            vow_tls_server_config_new(vs(CERT), vs(KEY), vs(&long), &mut s),
            INVALID_INPUT
        );
        assert_eq!(vow_tls_client_config_new(vs(""), vs(&ok), &mut c), OK);
        vow_tls_client_config_free(c);
        // 300 names of 255 bytes encode to more than 65535 bytes.
        let list = vec![ok.as_str(); 300].join(",");
        assert_eq!(
            vow_tls_client_config_new(vs(""), vs(&list), &mut c),
            INVALID_INPUT
        );
        assert_eq!(
            vow_tls_client_config_new(vs(""), vs("h2"), std::ptr::null_mut()),
            INVALID_INPUT
        );
    }
}
