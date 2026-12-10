//! Loopback echo demo: executor + io_uring driver end to end.
//!
//! Run: cargo run -p exec-driver --example echo

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::thread;

use exec_core::Executor;
use exec_driver::{DriverHandle, UringDriver};

const PAYLOAD: &[u8] =
    b"executor-kit: completion-first executor over the estate's uring-kit substrate\n";

fn main() {
    match uring_kit::Probe::detect() {
        Ok(probe) => {
            println!("kernel: {}", probe.kernel_release());
            println!("sqpoll permitted: {}", probe.sqpoll_permitted());
            println!("ext_arg: {}", probe.ext_arg());
        }
        Err(e) => println!("probe failed: {e}"),
    }
    if !UringDriver::available() {
        println!("io_uring unavailable on this kernel; nothing to demo");
        return;
    }

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind failed");
    let addr: SocketAddr = listener.local_addr().expect("local addr");
    let th = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 1024];
        loop {
            let n = sock.read(&mut buf).expect("read");
            if n == 0 {
                break;
            }
            sock.write_all(buf.get(..n).expect("echo read within buffer"))
                .expect("write");
        }
    });

    let driver = Arc::new(Mutex::new(UringDriver::new(64).expect("ring")));
    let handle = DriverHandle::new(driver.clone());
    let mut ex = Executor::with_driver(handle.driver());
    ex.block_on(async {
        let conn = handle
            .connect(addr)
            .expect("connect submit failed")
            .await
            .expect("connect failed");
        conn.write_all(PAYLOAD).await.expect("write");
        let mut rbuf = vec![0u8; uring_kit::DEFAULT_BUF_SIZE];
        let n = conn.read(&mut rbuf).await.expect("read");
        let echoed = rbuf.get(..n).expect("read within buffer").to_vec();
        conn.close().await.expect("close");
        println!("echoed back: {}", String::from_utf8_lossy(&echoed));
    });
    th.join().expect("echo thread");
}
