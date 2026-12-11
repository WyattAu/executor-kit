//! Sidecar tests: tokio services hosted inside the estate executor.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use exec_compat::{tokio_block_on, tokio_block_on_handle};
use exec_core::{sleep, Executor};

#[test]
fn tokio_futures_run_inside_our_executor() {
    let mut ex = Executor::new();
    let v = ex.block_on(async {
        tokio_block_on(async {
            tokio::time::sleep(Duration::from_millis(1)).await;
            6 * 7
        })
    });
    assert_eq!(v, 42);
}

#[test]
fn tokio_net_service_runs_as_a_sidecar_task() {
    let mut ex = Executor::new();
    let hit = Arc::new(AtomicBool::new(false));
    let h2 = Arc::clone(&hit);

    // A tokio TCP echo service hosted as one of our tasks, while our main
    // future keeps doing other work (sleeping on OUR timer).
    ex.spawn(async move {
        tokio_block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("tokio bind");
            let addr = listener.local_addr().expect("addr");
            tokio::spawn(async move {
                use tokio::io::AsyncWriteExt;
                let (mut sock, _) = listener.accept().await.expect("accept");
                sock.write_all(b"pong").await.expect("write");
            });
            let mut client = tokio::net::TcpStream::connect(addr).await.expect("connect");
            let mut buf = [0u8; 4];
            use tokio::io::AsyncReadExt;
            client.read_exact(&mut buf).await.expect("read");
            assert_eq!(&buf, b"pong");
            h2.store(true, Ordering::SeqCst);
        });
    });

    ex.block_on(async {
        while !hit.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(1)).await;
        }
    });
    assert!(hit.load(Ordering::SeqCst));
}

#[test]
fn existing_runtime_handle_is_reused() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let handle = rt.handle().clone();
    let mut ex = Executor::new();
    // Drive the shared runtime from inside our executor.
    let v = ex.block_on(async move { tokio_block_on_handle(&handle, async { "sidecar" }) });
    assert_eq!(v, "sidecar");
}
