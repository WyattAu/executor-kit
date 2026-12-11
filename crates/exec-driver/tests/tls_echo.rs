//! Loopback TLS echo over io_uring: client and server handshake
//! concurrently on one executor, exchange encrypted data, close
//! orderly. Requires `--features tls`.
#![cfg(feature = "tls")]

use std::sync::Arc;

use exec_core::{Executor, Notify};
use exec_driver::tls::TlsHandshake;
use exec_driver::{DriverHandle, UringDriver};
use exec_tls::rustls;
use exec_tls::rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use exec_tls::rustls::{ClientConfig, RootCertStore, ServerConfig};

const CERT_DER: &[u8] = include_bytes!("fixtures/tls/cert.der");
const CA_DER: &[u8] = include_bytes!("fixtures/tls/ca.der");
const KEY_DER: &[u8] = include_bytes!("fixtures/tls/key.der");

const PAYLOAD: &[u8] = b"tls over io_uring: encrypted echo through the completion slab\n";

fn configs() -> (Arc<ClientConfig>, Arc<ServerConfig>) {
    #[allow(deprecated)] // ring provider: light test build, no PQ needs
    let _ = rustls::crypto::ring::default_provider().install_default();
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

#[test]
fn tls_echo_over_uring() {
    if !UringDriver::available() {
        eprintln!("io_uring unavailable; skipping TLS echo");
        return;
    }
    let (client_cfg, server_cfg) = configs();

    let driver = Arc::new(std::sync::Mutex::new(
        UringDriver::new(64).expect("ring init"),
    ));
    let handle = DriverHandle::new(driver.clone());
    let mut ex = Executor::with_driver(handle.driver());
    let spawner = ex.handle();

    ex.block_on(async move {
        let listener = handle
            .bind("127.0.0.1:0".parse().expect("addr"))
            .expect("bind");
        let addr = listener.local_addr();

        let done = Notify::new();
        let done_server = done.clone();
        spawner.spawn(async move {
            let accepted = listener.accept().await.expect("accept");
            let mut tls = TlsHandshake::server(accepted, server_cfg)
                .expect("server tls")
                .await
                .expect("server handshake");
            let mut buf = vec![0u8; 4096];
            let n = tls.read(&mut buf).await.expect("server read");
            let echoed = buf.get(..n).expect("n within buf").to_vec();
            tls.write_all(&echoed).await.expect("server echo");
            tls.close().await.expect("server close");
            done_server.notify();
        });

        let client = handle
            .connect(addr)
            .expect("submit connect")
            .await
            .expect("connect");
        let name = ServerName::try_from("localhost").expect("static name");
        let mut tls = TlsHandshake::client(client, client_cfg, name)
            .expect("client tls")
            .await
            .expect("client handshake");
        tls.write_all(PAYLOAD).await.expect("client write");
        let mut buf = vec![0u8; 4096];
        let n = tls.read(&mut buf).await.expect("client read");
        assert_eq!(buf.get(..n), Some(PAYLOAD));
        tls.close().await.expect("client close");
        done.notified().await;
    });
}
