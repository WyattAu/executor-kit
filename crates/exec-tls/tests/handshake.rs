//! In-memory handshake + data exchange: two rustls ends over a duplex
//! byte pair, driven step by step exactly as an executor would.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::sync::Arc;

use exec_tls::{Duplex, TlsStream};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{ClientConfig, RootCertStore, ServerConfig};

const CERT_DER: &[u8] = include_bytes!("fixtures/cert.der");
const CA_DER: &[u8] = include_bytes!("fixtures/ca.der");
const KEY_DER: &[u8] = include_bytes!("fixtures/key.der");

struct End {
    to_peer: Rc<RefCell<VecDeque<u8>>>,
    from_peer: Rc<RefCell<VecDeque<u8>>>,
}

impl Duplex for End {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut q = self.from_peer.borrow_mut();
        if q.is_empty() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let mut n = 0;
        for dst in buf.iter_mut() {
            match q.pop_front() {
                Some(b) => {
                    *dst = b;
                    n += 1;
                }
                None => break,
            }
        }
        Ok(n)
    }

    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.to_peer.borrow_mut().extend(buf);
        Ok(buf.len())
    }
}

fn pair() -> (End, End) {
    let a_to_b = Rc::new(RefCell::new(VecDeque::new()));
    let b_to_a = Rc::new(RefCell::new(VecDeque::new()));
    (
        End {
            to_peer: Rc::clone(&a_to_b),
            from_peer: Rc::clone(&b_to_a),
        },
        End {
            to_peer: b_to_a,
            from_peer: a_to_b,
        },
    )
}

fn configs() -> (Arc<ClientConfig>, Arc<ServerConfig>) {
    // Ring provider keeps the test build light; the deprecation note is
    // about post-quantum algorithms we do not test here.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cert = CertificateDer::from(CERT_DER.to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(KEY_DER.to_vec()));
    let server = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .expect("server config accepts the fixture");
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(CA_DER.to_vec()))
        .expect("CA fixture as trust anchor");
    let client = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    (Arc::new(client), Arc::new(server))
}

fn handshake(client: &mut TlsStream, server: &mut TlsStream, c_io: &mut End, s_io: &mut End) {
    let mut converged = false;
    for _ in 0..64 {
        let c = client.handshake_step(c_io).expect("client step");
        let s = server.handshake_step(s_io).expect("server step");
        if c && s {
            converged = true;
            break;
        }
    }
    assert!(converged, "handshake did not converge in 64 steps");
}

#[test]
fn handshake_and_echo() {
    let (mut c_io, mut s_io) = pair();
    let (client_cfg, server_cfg) = configs();
    let name = ServerName::try_from("localhost").expect("static name");
    let mut client = TlsStream::client(client_cfg, name).expect("client end");
    let mut server = TlsStream::server(server_cfg).expect("server end");

    handshake(&mut client, &mut server, &mut c_io, &mut s_io);
    assert!(!client.is_handshaking());
    assert!(!server.is_handshaking());

    // client -> server
    let data = b"hello over tls";
    let n = client.write(&mut c_io, data).expect("client write");
    assert_eq!(n, data.len());
    let mut buf = [0u8; 128];
    let n = server.read(&mut s_io, &mut buf).expect("server read");
    assert_eq!(buf.get(..n), Some(&data[..]));

    // server -> client
    let reply = b"ack";
    let n = server.write(&mut s_io, reply).expect("server write");
    assert_eq!(n, reply.len());
    let n = client.read(&mut c_io, &mut buf).expect("client read");
    assert_eq!(buf.get(..n), Some(&reply[..]));

    // close_notify is an orderly EOF for the peer.
    client.close_notify(&mut c_io).expect("close_notify");
    let n = server.read(&mut s_io, &mut buf).expect("eof read");
    assert_eq!(n, 0);
}

#[test]
fn handshake_needs_both_sides() {
    let (mut c_io, _s_io) = pair();
    let (client_cfg, _server_cfg) = configs();
    let name = ServerName::try_from("localhost").expect("static name");
    let mut client = TlsStream::client(client_cfg, name).expect("client end");
    // Nobody answers: the step makes progress but cannot complete.
    let done = client.handshake_step(&mut c_io).expect("step");
    assert!(!done);
}

#[test]
fn read_before_any_data_would_block() {
    let (mut c_io, mut s_io) = pair();
    let (client_cfg, server_cfg) = configs();
    let name = ServerName::try_from("localhost").expect("static name");
    let mut client = TlsStream::client(client_cfg, name).expect("client end");
    let mut server = TlsStream::server(server_cfg).expect("server end");
    handshake(&mut client, &mut server, &mut c_io, &mut s_io);

    let mut buf = [0u8; 16];
    let err = server.read(&mut s_io, &mut buf).expect_err("no data yet");
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
}

/// Duplex that accepts a bounded amount per write, then WouldBlock until
/// drained: exercises the flush retry path.
struct Throttled {
    inner: End,
    budget: std::cell::Cell<usize>,
}

impl Duplex for Throttled {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let b = self.budget.get();
        if b == 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let n = buf.len().min(b);
        let n = self.inner.write(buf.get(..n).expect("bounded"))?;
        self.budget.set(b - n);
        Ok(n)
    }
}

#[test]
fn write_retries_after_would_block() {
    let (mut c_io, mut s_io) = pair();
    let (client_cfg, server_cfg) = configs();
    let name = ServerName::try_from("localhost").expect("static name");
    let mut client = TlsStream::client(client_cfg, name).expect("client end");
    let mut server = TlsStream::server(server_cfg).expect("server end");
    handshake(&mut client, &mut server, &mut c_io, &mut s_io);

    // Throttle the client's outbound bytes.
    let mut throttled = Throttled {
        inner: c_io,
        budget: std::cell::Cell::new(8),
    };
    let data = b"throttled payload";
    client.write(&mut throttled, data).expect("buffered write");
    // Flush is retried until the budget allows (the caller polls).
    for _ in 0..8 {
        throttled.budget.set(8);
        client.flush(&mut throttled).expect("flush");
    }
    let mut buf = [0u8; 64];
    let n = server.read(&mut s_io, &mut buf).expect("server read");
    assert_eq!(buf.get(..n), Some(&data[..]));
}

/// Delivers at most one byte per read: exercises partial-record buffering.
struct Trickle {
    inner: End,
}

impl Duplex for Trickle {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match buf.get_mut(..1) {
            Some(one) => self.inner.read(one),
            None => Err(io::ErrorKind::WouldBlock.into()),
        }
    }
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }
}

/// Peer at transport EOF / accepting everything.
struct EmptyIo;

impl Duplex for EmptyIo {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Ok(buf.len())
    }
}

#[test]
fn handshake_converges_with_trickled_bytes() {
    let (mut c_io, mut s_io) = pair();
    let (client_cfg, server_cfg) = configs();
    let name = ServerName::try_from("localhost").expect("static name");
    let mut client = TlsStream::client(client_cfg, name).expect("client end");
    let mut server = TlsStream::server(server_cfg).expect("server end");
    let mut ct = Trickle { inner: c_io };
    let mut st = Trickle { inner: s_io };
    let mut converged = false;
    for _ in 0..20_000 {
        let c = client.handshake_step(&mut ct).expect("client step");
        let s = server.handshake_step(&mut st).expect("server step");
        if c && s {
            converged = true;
            break;
        }
    }
    assert!(converged, "trickled handshake did not converge");
    c_io = ct.inner;
    s_io = st.inner;
    // Exchange still works after a byte-at-a-time handshake.
    let n = client.write(&mut c_io, b"ok").expect("write");
    assert_eq!(n, 2);
    let mut buf = [0u8; 8];
    let n = server.read(&mut s_io, &mut buf).expect("read");
    assert_eq!(buf.get(..n), Some(b"ok".as_slice()));
}

#[test]
fn read_at_transport_eof_reports_eof() {
    let (client_cfg, _server_cfg) = configs();
    let name = ServerName::try_from("localhost").expect("static name");
    let mut tls = TlsStream::client(client_cfg, name).expect("client end");
    let mut io = EmptyIo;
    let mut buf = [0u8; 8];
    assert_eq!(tls.read(&mut io, &mut buf).expect("eof read"), 0);
}

#[test]
fn close_notify_flushes_pending() {
    let (client_cfg, _server_cfg) = configs();
    let name = ServerName::try_from("localhost").expect("static name");
    let mut tls = TlsStream::client(client_cfg, name).expect("client end");
    let mut io = EmptyIo;
    tls.close_notify(&mut io).expect("close notify");
    assert!(!tls.has_pending());
}

#[test]
fn debug_reports_side_and_handshaking() {
    let (client_cfg, _server_cfg) = configs();
    let name = ServerName::try_from("localhost").expect("static name");
    let tls = TlsStream::client(client_cfg, name).expect("client end");
    let text = format!("{tls:?}");
    assert!(text.contains("client"), "{text}");
    assert!(text.contains("handshaking"), "{text}");
}
