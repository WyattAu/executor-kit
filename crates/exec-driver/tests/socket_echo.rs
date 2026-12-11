//! Plain-socket stress echo: large payload through write_all/read_owned,
//! no TLS. Isolates the driver's buffer lifecycle from the TLS bridge.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::thread;

use exec_core::Executor;
use exec_driver::{DriverHandle, UringDriver};

const TOTAL: usize = 100 * 1024;

#[test]
fn large_echo_roundtrip() {
    if !UringDriver::available() {
        eprintln!("io_uring unavailable; skipping");
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr: SocketAddr = listener.local_addr().expect("addr");
    let th = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        let mut buf = vec![0u8; 8192];
        let mut total = 0usize;
        while total < TOTAL {
            let n = sock.read(&mut buf).expect("echo read");
            if n == 0 {
                break;
            }
            sock.write_all(buf.get(..n).expect("n in buf"))
                .expect("echo write");
            total += n;
        }
        total
    });

    let payload: Vec<u8> = (0..TOTAL).map(|i| (i % 251) as u8).collect();
    let expected = payload.clone();

    let driver = Arc::new(Mutex::new(UringDriver::new(256).expect("ring")));
    let handle = DriverHandle::new(driver.clone());
    let mut ex = Executor::with_driver(handle.driver());

    ex.block_on(async move {
        let conn = handle
            .connect(addr)
            .expect("submit")
            .await
            .expect("connect");
        conn.write_all(&payload).await.expect("write");
        let mut got = Vec::with_capacity(TOTAL);
        while got.len() < TOTAL {
            let (res, buf) = conn.read_owned(vec![0u8; 4096]).await;
            let n = res.expect("read");
            if n == 0 {
                break;
            }
            got.extend_from_slice(buf.get(..n).expect("n in buf"));
        }
        assert_eq!(got.len(), TOTAL);
        assert_eq!(got, expected);
        conn.close().await.expect("close");
    });
    let echoed = th.join().expect("echo thread");
    assert_eq!(echoed, TOTAL);
}
