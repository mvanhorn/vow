//! TLS over TCP through `rustls` with the `ring` provider (KTD7), so no
//! OpenSSL is needed on any target. Clients trust the bundled Mozilla root
//! store plus any extra roots the caller passes.
//!
//! Two ways to open a stream:
//!
//! - Resumable, for tasks: `vow_tls_client_start` or `vow_tls_server_start`
//!   wraps a (usually non-blocking) TCP stream without any I/O, and
//!   `vow_tls_handshake` advances the handshake as far as the socket allows.
//!   It returns `VOW_E_WOULD_BLOCK` until the handshake is done;
//!   `vow_tls_interest` says whether to wait for readable or writable.
//! - Blocking, for simple callers: `vow_tls_connect` and `vow_tls_accept` run
//!   the whole handshake on a blocking socket inside the blocking-call hooks,
//!   so the scheduler hands off the worker while it runs.
//!
//! Writes are partial: `vow_tls_write` reports how many plaintext bytes the
//! TLS layer took. Taken bytes are never to be sent again, even when the
//! socket could not accept the encrypted records yet; `vow_tls_flush` pushes
//! those records out and returns `VOW_E_WOULD_BLOCK` while the socket is
//! full.

use crate::buf::{
    free_handle, handle, into_handle, need, put, slice, slice_mut, utf8, VowBuf, VowStr,
};
use crate::error::{
    from_io, io_status, set_os_error, status, VowStatus, VOW_E_INVALID_INPUT, VOW_E_WOULD_BLOCK,
    VOW_OK,
};
use crate::net::VowTcpStream;
use crate::poll::{VOW_POLL_READ, VOW_POLL_WRITE};
use crate::{blocking, tri};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::ServerConnection;
use rustls::{ClientConfig, ClientConnection, Connection, RootCertStore, ServerConfig};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

/// A TLS handshake or record failed: the certificate was rejected, the peer
/// spoke an unsupported protocol, or a record failed authentication.
pub const VOW_E_TLS: VowStatus = 12;

/// Longest single ALPN protocol name (RFC 7301).
pub const VOW_TLS_ALPN_MAX_NAME: usize = 255;
/// Longest encoded ALPN list: each name costs its length plus one byte, and
/// the list itself sits in a two-byte length field.
pub const VOW_TLS_ALPN_MAX_LIST: usize = 65535 - 2;

pub struct VowTlsClientConfig(Arc<ClientConfig>);
pub struct VowTlsServerConfig(Arc<ServerConfig>);

pub struct VowTls {
    conn: Connection,
    sock: TcpStream,
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn tls_status(e: &io::Error) -> VowStatus {
    let is_tls = e
        .get_ref()
        .is_some_and(|inner| inner.downcast_ref::<rustls::Error>().is_some());
    if is_tls {
        set_os_error(0);
        VOW_E_TLS
    } else {
        from_io(e)
    }
}

fn rustls_status(_e: rustls::Error) -> VowStatus {
    status(VOW_E_TLS)
}

/// Parses a comma-separated ALPN list. Each name is 1 to 255 bytes and the
/// encoded list fits its 16-bit length field; anything else is invalid input.
unsafe fn alpn_list(alpn: VowStr) -> Result<Vec<Vec<u8>>, VowStatus> {
    let s = utf8(alpn.ptr, alpn.len)?;
    let names: Vec<Vec<u8>> = s
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| p.as_bytes().to_vec())
        .collect();
    let mut encoded = 0usize;
    for n in &names {
        if n.len() > VOW_TLS_ALPN_MAX_NAME {
            return Err(status(VOW_E_INVALID_INPUT));
        }
        encoded += 1 + n.len();
    }
    if encoded > VOW_TLS_ALPN_MAX_LIST {
        return Err(status(VOW_E_INVALID_INPUT));
    }
    Ok(names)
}

/// Builds a client configuration. `extra_roots_pem` (may be empty) holds PEM
/// certificates trusted in addition to the bundled roots. `alpn` is a
/// comma-separated protocol list such as `"h2,http/1.1"`, or empty.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_client_config_new(
    extra_roots_pem: VowStr,
    alpn: VowStr,
    out: *mut *mut VowTlsClientConfig,
) -> VowStatus {
    tri!(need(out));
    let alpn = tri!(alpn_list(alpn));
    let pem = tri!(slice(extra_roots_pem.ptr, extra_roots_pem.len));
    let mut roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    for cert in CertificateDer::pem_slice_iter(pem) {
        let Ok(cert) = cert else {
            return status(VOW_E_INVALID_INPUT);
        };
        if roots.add(cert).is_err() {
            return status(VOW_E_INVALID_INPUT);
        }
    }
    let builder = tri!(ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(rustls_status));
    let mut cfg = builder.with_root_certificates(roots).with_no_client_auth();
    cfg.alpn_protocols = alpn;
    put(out, into_handle(VowTlsClientConfig(Arc::new(cfg))));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_tls_client_config_free(c: *mut VowTlsClientConfig) {
    free_handle(c);
}

/// Builds a server configuration from a PEM certificate chain and a PEM
/// private key (PKCS#8, PKCS#1 or SEC1).
#[no_mangle]
pub unsafe extern "C" fn vow_tls_server_config_new(
    cert_chain_pem: VowStr,
    key_pem: VowStr,
    alpn: VowStr,
    out: *mut *mut VowTlsServerConfig,
) -> VowStatus {
    tri!(need(out));
    let alpn = tri!(alpn_list(alpn));
    let chain_pem = tri!(slice(cert_chain_pem.ptr, cert_chain_pem.len));
    let key_pem = tri!(slice(key_pem.ptr, key_pem.len));
    let chain: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(chain_pem).collect();
    let Ok(chain) = chain else {
        return status(VOW_E_INVALID_INPUT);
    };
    if chain.is_empty() {
        return status(VOW_E_INVALID_INPUT);
    }
    let Ok(key) = PrivateKeyDer::from_pem_slice(key_pem) else {
        return status(VOW_E_INVALID_INPUT);
    };
    let builder = tri!(ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(rustls_status));
    let Ok(mut cfg) = builder.with_no_client_auth().with_single_cert(chain, key) else {
        return status(VOW_E_INVALID_INPUT);
    };
    cfg.alpn_protocols = alpn;
    put(out, into_handle(VowTlsServerConfig(Arc::new(cfg))));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_tls_server_config_free(c: *mut VowTlsServerConfig) {
    free_handle(c);
}

/// Takes ownership of `tcp`. Every function that receives a TCP stream for
/// TLS consumes it, even on failure, so the caller never closes it twice.
unsafe fn take_tcp(tcp: *mut VowTcpStream) -> Result<TcpStream, VowStatus> {
    if tcp.is_null() {
        return Err(status(VOW_E_INVALID_INPUT));
    }
    Ok(Box::from_raw(tcp).into_inner())
}

unsafe fn client_conn(
    cfg: *mut VowTlsClientConfig,
    server_name: VowStr,
) -> Result<Connection, VowStatus> {
    let cfg = handle(cfg)?;
    let name = utf8(server_name.ptr, server_name.len)?;
    let name = ServerName::try_from(name.to_owned()).map_err(|_| status(VOW_E_INVALID_INPUT))?;
    Ok(ClientConnection::new(cfg.0.clone(), name)
        .map_err(rustls_status)?
        .into())
}

unsafe fn server_conn(cfg: *mut VowTlsServerConfig) -> Result<Connection, VowStatus> {
    let cfg = handle(cfg)?;
    Ok(ServerConnection::new(cfg.0.clone())
        .map_err(rustls_status)?
        .into())
}

/// Wraps `tcp` (always consumed) in a client TLS stream for `server_name`
/// without doing any I/O. Drive the handshake with `vow_tls_handshake`.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_client_start(
    cfg: *mut VowTlsClientConfig,
    tcp: *mut VowTcpStream,
    server_name: VowStr,
    out: *mut *mut VowTls,
) -> VowStatus {
    let sock = tri!(take_tcp(tcp));
    tri!(need(out));
    let conn = tri!(client_conn(cfg, server_name));
    put(out, into_handle(VowTls { conn, sock }));
    VOW_OK
}

/// Wraps `tcp` (always consumed) in a server TLS stream without doing any
/// I/O. Drive the handshake with `vow_tls_handshake`.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_server_start(
    cfg: *mut VowTlsServerConfig,
    tcp: *mut VowTcpStream,
    out: *mut *mut VowTls,
) -> VowStatus {
    let sock = tri!(take_tcp(tcp));
    tri!(need(out));
    let conn = tri!(server_conn(cfg));
    put(out, into_handle(VowTls { conn, sock }));
    VOW_OK
}

fn drive_handshake(t: &mut VowTls) -> VowStatus {
    while t.conn.is_handshaking() {
        if let Err(e) = t.conn.complete_io(&mut t.sock) {
            return tls_status(&e);
        }
    }
    // Push out the last handshake flight; a full socket is fine, since every
    // later read, write or flush sends what is still pending.
    match flush_pending(t) {
        VOW_OK | VOW_E_WOULD_BLOCK => VOW_OK,
        other => other,
    }
}

/// Advances the handshake as far as the socket allows. `VOW_OK` once it is
/// complete, `VOW_E_WOULD_BLOCK` when it must wait for the socket (see
/// `vow_tls_interest`), `VOW_E_TLS` when it failed. Safe to call again after
/// completion.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_handshake(t: *mut VowTls) -> VowStatus {
    let t = tri!(handle(t));
    drive_handshake(t)
}

/// What the stream is waiting for: `VOW_POLL_READ`, `VOW_POLL_WRITE`, both,
/// or 0.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_interest(t: *mut VowTls) -> u32 {
    match t.as_ref() {
        Some(t) => {
            (if t.conn.wants_read() {
                VOW_POLL_READ
            } else {
                0
            }) | (if t.conn.wants_write() {
                VOW_POLL_WRITE
            } else {
                0
            })
        }
        None => 0,
    }
}

unsafe fn blocking_open(
    sock: TcpStream,
    conn: Result<Connection, VowStatus>,
    out: *mut *mut VowTls,
) -> VowStatus {
    let conn = tri!(conn);
    let mut t = VowTls { conn, sock };
    let st = blocking::run(|| drive_handshake(&mut t));
    if st != VOW_OK {
        return st;
    }
    put(out, into_handle(t));
    VOW_OK
}

/// Takes `tcp` (always consumed, even on failure), runs the whole client
/// handshake for `server_name` on the blocking socket inside the
/// blocking-call hooks, and returns the TLS stream.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_connect(
    cfg: *mut VowTlsClientConfig,
    tcp: *mut VowTcpStream,
    server_name: VowStr,
    out: *mut *mut VowTls,
) -> VowStatus {
    let sock = tri!(take_tcp(tcp));
    tri!(need(out));
    blocking_open(sock, client_conn(cfg, server_name), out)
}

/// Takes `tcp` (always consumed), runs the whole server handshake on the
/// blocking socket inside the blocking-call hooks, and returns the stream.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_accept(
    cfg: *mut VowTlsServerConfig,
    tcp: *mut VowTcpStream,
    out: *mut *mut VowTls,
) -> VowStatus {
    let sock = tri!(take_tcp(tcp));
    tri!(need(out));
    blocking_open(sock, server_conn(cfg), out)
}

/// Writes pending TLS records to the socket.
fn flush_pending(t: &mut VowTls) -> VowStatus {
    while t.conn.wants_write() {
        if let Err(e) = t.conn.write_tls(&mut t.sock) {
            return tls_status(&e);
        }
    }
    VOW_OK
}

/// Reads decrypted bytes; `*n` is 0 after the peer's close_notify. Pending
/// outgoing records are sent first.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_read(
    t: *mut VowTls,
    dst: *mut u8,
    cap: usize,
    n: *mut usize,
) -> VowStatus {
    tri!(need(n));
    let t = tri!(handle(t));
    let dst = tri!(slice_mut(dst, cap));
    loop {
        match flush_pending(t) {
            VOW_OK | VOW_E_WOULD_BLOCK => {}
            other => return other,
        }
        match t.conn.reader().read(dst) {
            Ok(got) => {
                put(n, got);
                return VOW_OK;
            }
            // No plaintext buffered yet: read more records below.
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            // Includes UnexpectedEof: the peer closed TCP without close_notify.
            Err(e) => return tls_status(&e),
        }
        if let Err(e) = t.conn.read_tls(&mut t.sock) {
            return tls_status(&e);
        }
        if let Err(e) = t.conn.process_new_packets() {
            // Send the alert rustls queued, then report the failure.
            let _ = flush_pending(t);
            return rustls_status(e);
        }
    }
}

/// Hands up to `len` plaintext bytes to the TLS layer and tries to send them.
/// `*n` is how many bytes the TLS layer took; those bytes belong to it now and
/// must not be passed again, even if this call could not send them all (send
/// the rest with `vow_tls_flush`). Returns `VOW_E_WOULD_BLOCK` with `*n == 0`
/// only when the TLS layer's buffer is full and the socket cannot drain it.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_write(
    t: *mut VowTls,
    data: *const u8,
    len: usize,
    n: *mut usize,
) -> VowStatus {
    tri!(need(n));
    let t = tri!(handle(t));
    let data = tri!(slice(data, len));
    put(n, 0);
    let mut took = tri!(t.conn.writer().write(data).map_err(|e| tls_status(&e)));
    if took == 0 && !data.is_empty() {
        // Buffer full: drain it, then try once more.
        let st = flush_pending(t);
        if st != VOW_OK {
            return st;
        }
        took = tri!(t.conn.writer().write(data).map_err(|e| tls_status(&e)));
    }
    put(n, took);
    // Best effort: the taken bytes are queued; a full socket is not an error
    // here, and any other failure surfaces on the next call.
    let _ = flush_pending(t);
    VOW_OK
}

/// Sends queued TLS records. `VOW_OK` when nothing is left,
/// `VOW_E_WOULD_BLOCK` while the socket is full.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_flush(t: *mut VowTls) -> VowStatus {
    let t = tri!(handle(t));
    flush_pending(t)
}

/// The protocol chosen by ALPN, or an empty buffer if none was negotiated.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_alpn(t: *mut VowTls, out: *mut VowBuf) -> VowStatus {
    tri!(need(out));
    let t = tri!(handle(t));
    let p = t.conn.alpn_protocol().map(<[u8]>::to_vec);
    put(out, VowBuf::from_vec(p.unwrap_or_default()));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_tls_set_nonblocking(t: *mut VowTls, on: u8) -> VowStatus {
    let t = tri!(handle(t));
    io_status(t.sock.set_nonblocking(on != 0))
}

/// Raw socket under the TLS stream, for the poller.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_raw(t: *mut VowTls) -> u64 {
    match t.as_ref() {
        Some(t) => crate::net::raw_of(&t.sock),
        None => u64::MAX,
    }
}

/// Sends close_notify (best effort) and closes the stream and its socket.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_close(t: *mut VowTls) {
    if t.is_null() {
        return;
    }
    let mut t = Box::from_raw(t);
    t.conn.send_close_notify();
    let _ = flush_pending(&mut t);
}
