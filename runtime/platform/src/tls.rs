//! TLS over TCP through `rustls` with the `ring` provider (KTD7), so no
//! OpenSSL is needed on any target. Clients trust the bundled Mozilla root
//! store plus any extra roots the caller passes.
//!
//! `vow_tls_connect` and `vow_tls_accept` take ownership of a blocking TCP
//! stream and finish the handshake before returning, so certificate errors
//! surface there. After that the stream may be switched to non-blocking for
//! the poller; reads and writes then return `VOW_E_WOULD_BLOCK` as TCP does.

use crate::buf::{bytes, free_handle, handle, into_handle, put, tri, utf8, VowBuf, VowStr};
use crate::error::{
    from_io, io_status, set_os_error, status, VowStatus, VOW_E_INVALID_INPUT, VOW_OK,
};
use crate::net::VowTcpStream;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::StreamOwned;
use rustls::{ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

/// A TLS handshake or record failed: the certificate was rejected, the peer
/// spoke an unsupported protocol, or a record failed authentication.
pub const VOW_E_TLS: VowStatus = 12;

pub struct VowTlsClientConfig(Arc<ClientConfig>);
pub struct VowTlsServerConfig(Arc<ServerConfig>);

pub enum VowTls {
    Client(StreamOwned<ClientConnection, TcpStream>),
    Server(StreamOwned<ServerConnection, TcpStream>),
}

impl VowTls {
    fn tcp(&self) -> &TcpStream {
        match self {
            VowTls::Client(s) => &s.sock,
            VowTls::Server(s) => &s.sock,
        }
    }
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

unsafe fn alpn_list(alpn: VowStr) -> Result<Vec<Vec<u8>>, VowStatus> {
    let s = utf8(alpn.ptr, alpn.len)?;
    Ok(s.split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| p.as_bytes().to_vec())
        .collect())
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
    let mut roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let pem = bytes(extra_roots_pem.ptr, extra_roots_pem.len);
    if !pem.is_empty() {
        for cert in CertificateDer::pem_slice_iter(pem) {
            let Ok(cert) = cert else {
                return status(VOW_E_INVALID_INPUT);
            };
            if roots.add(cert).is_err() {
                return status(VOW_E_INVALID_INPUT);
            }
        }
    }
    let builder = tri!(ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(rustls_status));
    let mut cfg = builder.with_root_certificates(roots).with_no_client_auth();
    cfg.alpn_protocols = tri!(alpn_list(alpn));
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
    let chain: Result<Vec<_>, _> =
        CertificateDer::pem_slice_iter(bytes(cert_chain_pem.ptr, cert_chain_pem.len)).collect();
    let Ok(chain) = chain else {
        return status(VOW_E_INVALID_INPUT);
    };
    if chain.is_empty() {
        return status(VOW_E_INVALID_INPUT);
    }
    let Ok(key) = PrivateKeyDer::from_pem_slice(bytes(key_pem.ptr, key_pem.len)) else {
        return status(VOW_E_INVALID_INPUT);
    };
    let builder = tri!(ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(rustls_status));
    let Ok(mut cfg) = builder.with_no_client_auth().with_single_cert(chain, key) else {
        return status(VOW_E_INVALID_INPUT);
    };
    cfg.alpn_protocols = tri!(alpn_list(alpn));
    put(out, into_handle(VowTlsServerConfig(Arc::new(cfg))));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_tls_server_config_free(c: *mut VowTlsServerConfig) {
    free_handle(c);
}

/// Takes `tcp` (always consumed, even on failure), runs the client handshake
/// for `server_name`, and returns the TLS stream.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_connect(
    cfg: *mut VowTlsClientConfig,
    tcp: *mut VowTcpStream,
    server_name: VowStr,
    out: *mut *mut VowTls,
) -> VowStatus {
    if tcp.is_null() {
        return status(VOW_E_INVALID_INPUT);
    }
    let sock = Box::from_raw(tcp).0;
    let cfg = tri!(handle(cfg));
    let name = tri!(utf8(server_name.ptr, server_name.len));
    let Ok(name) = ServerName::try_from(name.to_owned()) else {
        return status(VOW_E_INVALID_INPUT);
    };
    let conn = tri!(ClientConnection::new(cfg.0.clone(), name).map_err(rustls_status));
    let mut s = StreamOwned::new(conn, sock);
    while s.conn.is_handshaking() {
        if let Err(e) = s.conn.complete_io(&mut s.sock) {
            return tls_status(&e);
        }
    }
    put(out, into_handle(VowTls::Client(s)));
    VOW_OK
}

/// Takes `tcp` (always consumed), runs the server handshake, and returns the
/// TLS stream.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_accept(
    cfg: *mut VowTlsServerConfig,
    tcp: *mut VowTcpStream,
    out: *mut *mut VowTls,
) -> VowStatus {
    if tcp.is_null() {
        return status(VOW_E_INVALID_INPUT);
    }
    let sock = Box::from_raw(tcp).0;
    let cfg = tri!(handle(cfg));
    let conn = tri!(ServerConnection::new(cfg.0.clone()).map_err(rustls_status));
    let mut s = StreamOwned::new(conn, sock);
    while s.conn.is_handshaking() {
        if let Err(e) = s.conn.complete_io(&mut s.sock) {
            return tls_status(&e);
        }
    }
    put(out, into_handle(VowTls::Server(s)));
    VOW_OK
}

/// Reads decrypted bytes; `*n` is 0 after the peer's close_notify.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_read(
    t: *mut VowTls,
    dst: *mut u8,
    cap: usize,
    n: *mut usize,
) -> VowStatus {
    let t = tri!(handle(t));
    let dst: &mut [u8] = if cap == 0 {
        &mut []
    } else {
        std::slice::from_raw_parts_mut(dst, cap)
    };
    let r = match t {
        VowTls::Client(s) => s.read(dst),
        VowTls::Server(s) => s.read(dst),
    };
    match r {
        Ok(got) => {
            put(n, got);
            VOW_OK
        }
        Err(e) => tls_status(&e),
    }
}

/// Encrypts and writes all of `data`, then flushes it to the socket.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_write(t: *mut VowTls, data: *const u8, len: usize) -> VowStatus {
    let t = tri!(handle(t));
    let data = bytes(data, len);
    let r = match t {
        VowTls::Client(s) => s.write_all(data).and_then(|()| s.flush()),
        VowTls::Server(s) => s.write_all(data).and_then(|()| s.flush()),
    };
    match r {
        Ok(()) => VOW_OK,
        Err(e) => tls_status(&e),
    }
}

/// The protocol chosen by ALPN, or an empty buffer if none was negotiated.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_alpn(t: *mut VowTls, out: *mut VowBuf) -> VowStatus {
    let t = tri!(handle(t));
    let p = match t {
        VowTls::Client(s) => s.conn.alpn_protocol().map(<[u8]>::to_vec),
        VowTls::Server(s) => s.conn.alpn_protocol().map(<[u8]>::to_vec),
    };
    put(out, VowBuf::from_vec(p.unwrap_or_default()));
    VOW_OK
}

#[no_mangle]
pub unsafe extern "C" fn vow_tls_set_nonblocking(t: *mut VowTls, on: u8) -> VowStatus {
    let t = tri!(handle(t));
    io_status(t.tcp().set_nonblocking(on != 0))
}

/// Raw socket under the TLS stream, for the poller.
#[no_mangle]
pub unsafe extern "C" fn vow_tls_raw(t: *mut VowTls) -> u64 {
    match t.as_ref() {
        Some(t) => crate::net::raw_of(t.tcp()),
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
    match &mut *t {
        VowTls::Client(s) => {
            s.conn.send_close_notify();
            let _ = s.conn.complete_io(&mut s.sock);
        }
        VowTls::Server(s) => {
            s.conn.send_close_notify();
            let _ = s.conn.complete_io(&mut s.sock);
        }
    }
}
