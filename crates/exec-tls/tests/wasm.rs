//! wasm runtime test for the TLS layer: full in-memory handshake and echo
//! under Node, with the pure-Rust provider (no kernel socket involved, so
//! this runs on wasm32-unknown-unknown).
#![cfg(target_family = "wasm")]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::sync::Arc;

use exec_tls::{Duplex, TlsStream};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use wasm_bindgen_test::wasm_bindgen_test;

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
    exec_tls::install_wasm_provider().expect("provider installs once");
    let cert = CertificateDer::from(CERT_DER.to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(KEY_DER.to_vec()));
    let server = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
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

#[wasm_bindgen_test]
fn tls_handshake_and_echo_on_wasm() {
    let (mut c_io, mut s_io) = pair();
    let (client_cfg, server_cfg) = configs();
    let name = ServerName::try_from("localhost").expect("static name");
    let mut client = TlsStream::client(client_cfg, name).expect("client end");
    let mut server = TlsStream::server(server_cfg).expect("server end");

    let mut converged = false;
    for _ in 0..20_000 {
        let c = client.handshake_step(&mut c_io).expect("client step");
        let s = server.handshake_step(&mut s_io).expect("server step");
        if c && s {
            converged = true;
            break;
        }
    }
    assert!(converged, "handshake did not converge");

    let payload = b"tls on wasm: pure-Rust provider";
    let n = client.write(&mut c_io, payload).expect("client write");
    assert_eq!(n, payload.len());
    let mut buf = [0u8; 128];
    let n = server.read(&mut s_io, &mut buf).expect("server read");
    assert_eq!(buf.get(..n), Some(&payload[..]));

    let reply = b"ack";
    server.write(&mut s_io, reply).expect("server write");
    let n = client.read(&mut c_io, &mut buf).expect("client read");
    assert_eq!(buf.get(..n), Some(&reply[..]));
}
