//! Native io_uring file IO.
#![cfg(not(target_family = "wasm"))]

use std::sync::{Arc, Mutex};

use exec_core::Executor;
use exec_driver::{DriverHandle, UringDriver};

#[test]
fn positional_file_write_then_read() {
    if !UringDriver::available() {
        eprintln!("io_uring unavailable; skipping");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("payload.bin");

    let driver = Arc::new(Mutex::new(UringDriver::new(32).expect("ring")));
    let handle = DriverHandle::new(driver.clone());
    let mut ex = Executor::with_driver(handle.driver());

    let payload: Vec<u8> = (0..300).map(|i| (i % 251) as u8).collect();
    let expected = payload.clone();
    ex.block_on(async move {
        let file = handle.create(&path).expect("create");
        file.write_at(128, &payload).await.expect("write_at");
        let mut got = Vec::new();
        let mut offset = 128u64;
        loop {
            let (res, buf) = file.read_at(offset, vec![0u8; 4096]).await;
            let n = res.expect("read_at");
            if n == 0 {
                break;
            }
            got.extend_from_slice(buf.get(..n).expect("n in buf"));
            offset += n as u64;
        }
        file.close().await.expect("close");
        assert_eq!(got, expected);
    });
}
