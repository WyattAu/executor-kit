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
