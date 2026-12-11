//! Loopback echo over the executor + io_uring driver: the end-to-end
//! proof that the completion slab, waker routing, and idle tick work.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::thread;

use exec_core::Executor;
use exec_driver::{DriverHandle, UringDriver};

const PAYLOAD: &[u8] = b"executor-kit loopback echo: completion-first, zero-unsafe driver\n";

fn echoer(listener: TcpListener) {
    let (mut sock, _) = listener.accept().expect("echoer accept failed");
    let mut buf = [0u8; 1024];
    loop {
        let n = sock.read(&mut buf).expect("echoer read failed");
        if n == 0 {
            break;
        }
        sock.write_all(buf.get(..n).expect("echoer read within buffer"))
            .expect("echoer write failed");
    }
}

#[test]
fn loopback_echo_over_uring() {
    if !UringDriver::available() {
        eprintln!("io_uring unavailable or kernel too old; skipping echo test");
        return;
    }

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind failed");
    let addr: SocketAddr = listener.local_addr().expect("local addr failed");
    let th = thread::spawn(move || echoer(listener));

    let driver = Arc::new(Mutex::new(UringDriver::new(64).expect("ring init failed")));
    let handle = DriverHandle::new(driver.clone());
    let mut ex = Executor::with_driver(handle.driver());

    let received = Arc::new(Mutex::new(Vec::new()));
    let received2 = Arc::clone(&received);

    ex.block_on(async move {
        let conn = handle
            .connect(addr)
            .expect("connect submit failed")
            .await
            .expect("connect failed");
        conn.write_all(PAYLOAD).await.expect("write failed");
        // Accumulate until the full payload is back (loopback usually
        // delivers in one chunk, but TCP makes no promise).
        let mut rbuf = vec![0u8; uring_kit::DEFAULT_BUF_SIZE];
        while received2.lock().expect("result mutex poisoned").len() < PAYLOAD.len() {
            let n = conn.read(&mut rbuf).await.expect("read failed");
            if n == 0 {
                break;
            }
            let mut guard = received2.lock().expect("result mutex poisoned");
            guard.extend_from_slice(rbuf.get(..n).expect("read within buffer"));
        }
        conn.close().await.expect("close failed");
    });

    th.join().expect("echo thread panicked");
    let got = received.lock().expect("result mutex poisoned");
    assert_eq!(&*got, PAYLOAD);
}

#[test]
fn driver_reports_when_unavailable() {
    // Sanity on the probe gate itself: either available (kernel has
    // io_uring) or the report says so — never a panic.
    let _ = UringDriver::available();
}

#[test]
fn config_builds_driver_with_sqpoll_ladder() {
    if !UringDriver::available() {
        eprintln!("io_uring unavailable; skipping config test");
        return;
    }
    // sqpoll: true exercises the ladder: permitted -> SQPOLL ring,
    // otherwise a silent fallback. Either way construction succeeds.
    let cfg = exec_driver::UringConfig {
        entries: 32,
        sqpoll: true,
        ..exec_driver::UringConfig::default()
    };
    let driver = UringDriver::from_config(cfg).expect("config driver");
    let handle = DriverHandle::new(Arc::new(Mutex::new(driver)));
    let listener = handle
        .bind("127.0.0.1:0".parse().expect("addr"))
        .expect("bind");
    drop(listener);
}
