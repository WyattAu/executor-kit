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

#[test]
fn file_engine_rejects_socket_ops_and_bad_handles() {
    use engine_core::buffer::BufferPool;
    use engine_core::engine::Engine;
    use engine_core::token::Token;
    use exec_driver::file_engine::FileEngine;

    let mut engine = FileEngine::new(BufferPool::new(2, 64).expect("pool"));
    let t = Token::new(engine_core::token::Op::Read, 0, 0, 0);

    assert_eq!(engine.kind(), "std-file");
    assert!(!engine.direct_files());
    assert_eq!(engine.file_table_size(), 0);
    assert!(!engine.accept_allocates());
    assert!(engine.add_listener(3, t).is_err());
    assert!(engine.add_stream(3, t).is_err());
    assert!(engine.register_conn(0, 3).is_err());
    assert!(engine.read(t, 3, 0).is_err());
    assert!(engine.write(t, 3, 0, 1, 0).is_err());
    assert!(engine
        .connect(t, "127.0.0.1:9".parse().expect("addr"))
        .is_err());
    assert!(engine
        .read_vectored(t, 3, Vec::new().into_boxed_slice())
        .is_err());
    assert!(engine
        .write_vectored(t, 3, Vec::new().into_boxed_slice())
        .is_err());
    assert!(engine
        .connect_unix(t, std::path::Path::new("/tmp/x"))
        .is_err());
    assert!(engine.accept(3, t).is_err());
    assert!(engine.splice_pump(t, 3, t, 4).is_err());
    assert!(engine.read_at(t, 99, 0, 0).is_err()); // unknown handle
    assert!(engine.write_at(t, 99, 0, 1, 0).is_err());
    assert!(engine.close(t, 99).is_err());
    engine.remove(99); // no-op
    assert_eq!(engine.take_accepted(3), None);
    let mut out = Vec::new();
    engine.poll(None, &mut out).expect("poll is a no-op");

    // Writing more than a slot holds is rejected.
    let path = std::path::PathBuf::from("/tmp/file-engine-bad-write.bin");
    let fd = engine.open(&path).expect("open");
    let too_big = engine.pool().buf_size() + 1;
    assert!(engine.write_at(t, fd, 0, too_big, 0).is_err());
    engine.close(t, fd).expect("close");
    let _ = std::fs::remove_file(&path);
}
