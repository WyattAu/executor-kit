//! Portable file engine: runs natively and on WASI (wasmtime), no kernel
//! ring involved.

#[test]
fn portable_file_engine_roundtrip() {
    use engine_core::buffer::BufferPool;
    use engine_core::engine::Engine;
    use engine_core::token::Token;
    use exec_driver::file_engine::FileEngine;

    let pool = BufferPool::new(4, 64).expect("pool");
    let mut engine = FileEngine::new(pool);
    // A fixed /tmp path instead of tempfile: WASI needs a preopened dir
    // and TMPDIR, and this test only needs one writable file.
    let path = std::path::PathBuf::from("/tmp/portable-file-engine-test.bin");
    let _ = std::fs::remove_file(&path);
    let fd = engine.open(&path).expect("open");

    let payload = b"portable file engine";
    engine
        .pool_mut()
        .slot_mut(0)
        .get_mut(..payload.len())
        .expect("slot range")
        .copy_from_slice(payload);
    let poll = engine
        .write_at(
            Token::new(engine_core::token::Op::Write, 0, 0, 0),
            fd,
            0,
            payload.len(),
            0,
        )
        .expect("write_at");
    assert!(
        matches!(poll, engine_core::engine::Poll::Done(n) if n as usize == payload.len()),
        "{poll:?}"
    );

    let poll = engine
        .read_at(Token::new(engine_core::token::Op::Read, 1, 1, 0), fd, 1, 0)
        .expect("read_at");
    assert!(
        matches!(poll, engine_core::engine::Poll::Done(n) if n as usize == payload.len()),
        "{poll:?}"
    );
    assert_eq!(
        engine.pool().slot(1).get(..payload.len()),
        Some(&payload[..])
    );

    // Socket ops are unsupported, and close retires the handle.
    assert!(engine
        .add_stream(fd, Token::new(engine_core::token::Op::Read, 0, 2, 0))
        .is_err());
    engine
        .close(Token::new(engine_core::token::Op::Close, 0, 3, 0), fd)
        .expect("close");
    assert!(engine
        .read_at(Token::new(engine_core::token::Op::Read, 0, 4, 0), fd, 0, 0)
        .is_err());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn shared_file_futures_run_over_the_portable_engine() {
    use std::sync::{Arc, Mutex};

    use engine_core::buffer::BufferPool;
    use exec_core::Executor;
    use exec_driver::file_engine::FileEngine;
    use exec_ops::{FileRead, FileWrite, OpContext};

    let engine = Arc::new(Mutex::new(FileEngine::new(
        BufferPool::new(4, 64).expect("pool"),
    )));
    let path = std::path::PathBuf::from("/tmp/portable-file-futures-test.bin");
    let _ = std::fs::remove_file(&path);
    let fd = engine.lock().expect("engine").open(&path).expect("open");
    let ctx: Arc<Mutex<dyn OpContext + Send>> = engine.clone();

    let mut ex = Executor::new();
    ex.block_on(FileWrite::new(ctx.clone(), fd, 0, b"hello over ops"))
        .expect("write");
    let (res, buf) = ex.block_on(FileRead::new(ctx, fd, 0, vec![0u8; 64]));
    let n = res.expect("read");
    assert_eq!(buf.get(..n), b"hello over ops".get(..n));
    let _ = std::fs::remove_file(&path);
}
