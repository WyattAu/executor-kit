//! Readiness fallback driver (MioEngine): same op futures, epoll backend.
#![cfg(feature = "mio-fallback")]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use exec_core::Executor;
use exec_driver::DriverHandle;

const PAYLOAD: &[u8] = b"mio fallback echo: readiness translated into completions\n";

#[test]
fn connect_write_read_close_over_mio() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr: SocketAddr = listener.local_addr().expect("addr");
    let th = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 1024];
        let n = sock.read(&mut buf).expect("echo read");
        sock.write_all(buf.get(..n).expect("n in buf"))
            .expect("echo write");
    });

    let handle = DriverHandle::new_mio(64, 4096).expect("mio driver");
    let mut ex = Executor::with_driver(handle.driver());

    let received = Arc::new(Mutex::new(Vec::new()));
    let r2 = Arc::clone(&received);
    ex.block_on(async move {
        let conn = handle
            .connect(addr)
            .expect("submit")
            .await
            .expect("connect");
        conn.write_all(PAYLOAD).await.expect("write");
        let mut rbuf = vec![0u8; 4096];
        while r2.lock().expect("poisoned").len() < PAYLOAD.len() {
            let n = conn.read(&mut rbuf).await.expect("read");
            if n == 0 {
                break;
            }
            r2.lock()
                .expect("poisoned")
                .extend_from_slice(rbuf.get(..n).expect("n"));
        }
        conn.close().await.expect("close");
    });
    th.join().expect("echo thread");
    assert_eq!(&*received.lock().expect("poisoned"), PAYLOAD);
}

#[test]
fn accept_serves_a_std_client_over_mio() {
    let handle = DriverHandle::new_mio(64, 4096).expect("mio driver");
    // Bind is synchronous (ring registration), so the client thread
    // knows the address before the executor starts.
    let listener = handle
        .bind("127.0.0.1:0".parse().expect("addr"))
        .expect("bind");
    let addr = listener.local_addr();
    let client = thread::spawn(move || {
        let mut stream = TcpStream::connect(addr).expect("std connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        stream.write_all(b"ping").expect("client write");
        let mut buf = [0u8; 4];
        stream.read_exact(&mut buf).expect("client read");
        assert_eq!(&buf, b"ping");
    });

    let mut ex = Executor::with_driver(handle.driver());
    ex.block_on(async {
        let conn = listener.accept().await.expect("accept");
        let mut buf = vec![0u8; 4096];
        let n = conn.read(&mut buf).await.expect("read");
        conn.write_all(buf.get(..n).expect("n"))
            .await
            .expect("write");
        let _ = conn.close().await;
    });
    client.join().expect("client thread");
}
