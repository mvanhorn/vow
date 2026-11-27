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
    fn vow_tls_write(t: *mut VowTls, d: *const u8, len: usize) -> i32;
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
                assert_eq!(vow_tls_write(t, buf.as_ptr(), n), OK);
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
        assert_eq!(vow_tls_write(t, msg.as_ptr(), msg.len()), OK);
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
