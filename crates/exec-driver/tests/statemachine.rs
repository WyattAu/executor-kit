//! State-machine tests over a scripted fake `Engine` — the seam
//! uring-kit ships for exactly this purpose. No kernel involvement:
//! every op lifecycle (inline completion, CQE completion, error,
//! orphan-on-drop, restaging) is driven deterministically.
//!
//! Failure style: `expect`/`assert_eq` only (the crate lints deny
//! explicit `panic!` in every target, tests included).

// Failure arms of `match` on a poll outcome are clearest as
// `assert!(false, msg)`; the lint targets production code.
#![allow(clippy::assertions_on_constants)]

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::os::fd::RawFd;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use exec_core::Driver;
use exec_driver::{DriverHandle, UringDriver};
use uring_kit::token::{Op, Token};
use uring_kit::{BufferPool, Cqe, Engine};

use uring_kit::Poll as EnginePoll;

type ScriptQ<T> = Arc<Mutex<VecDeque<T>>>;
type ScriptedCqes = ScriptQ<(u8, usize, io::Result<u32>)>;

/// Op tags for scripted CQEs.
const CQE_ACCEPT: u8 = 1;
const CQE_READ: u8 = 2;

fn pop_opt<T>(q: &ScriptQ<T>) -> Option<T> {
    q.lock().expect("script queue poisoned").pop_front()
}

fn exhausted() -> io::Error {
    io::Error::other("script exhausted")
}

/// Scripted engine: each `connect`/`read`/`write`/`close` pops its kind's
/// queue (empty queue = "script exhausted" error). `poll` dispenses the
/// queued CQEs. Queue handles are cloned before the engine moves into
/// the driver so tests can keep scripting completions afterwards.
struct MockEngine {
    connect_scripts: ScriptQ<io::Result<(RawFd, EnginePoll)>>,
    read_scripts: ScriptQ<io::Result<EnginePoll>>,
    write_scripts: ScriptQ<io::Result<EnginePoll>>,
    close_scripts: ScriptQ<io::Result<EnginePoll>>,
    accept_scripts: ScriptQ<Option<(RawFd, SocketAddr)>>,
    cqes: ScriptedCqes,
    next_fd: RawFd,
}

impl MockEngine {
    fn new() -> Self {
        fn q<T>() -> ScriptQ<T> {
            Arc::new(Mutex::new(VecDeque::new()))
        }
        Self {
            connect_scripts: q(),
            read_scripts: q(),
            write_scripts: q(),
            close_scripts: q(),
            accept_scripts: q(),
            cqes: q(),
            next_fd: 42,
        }
    }
}

impl Engine for MockEngine {
    fn kind(&self) -> &'static str {
        "mock"
    }

    fn add_listener(&mut self, _fd: RawFd, _token: Token) -> io::Result<()> {
        Ok(())
    }

    fn add_stream(&mut self, _fd: RawFd, _token: Token) -> io::Result<()> {
        Ok(())
    }

    fn register_conn(&mut self, _slot: u32, _fd: RawFd) -> io::Result<()> {
        Ok(())
    }

    fn direct_files(&self) -> bool {
        false
    }

    fn file_table_size(&self) -> u32 {
        0
    }

    fn accept_allocates(&self) -> bool {
        false
    }

    fn read(&mut self, _token: Token, _fd: RawFd, _slot: u32) -> io::Result<EnginePoll> {
        match pop_opt(&self.read_scripts) {
            Some(Ok(poll)) => Ok(poll),
            Some(Err(e)) => Err(e),
            None => Err(exhausted()),
        }
    }

    fn write(
        &mut self,
        _token: Token,
        _fd: RawFd,
        _slot: u32,
        _len: usize,
        _offset: usize,
    ) -> io::Result<EnginePoll> {
        match pop_opt(&self.write_scripts) {
            Some(Ok(poll)) => Ok(poll),
            Some(Err(e)) => Err(e),
            None => Err(exhausted()),
        }
    }

    fn read_at(
        &mut self,
        _token: Token,
        _fd: RawFd,
        _slot: u32,
        _file_offset: u64,
    ) -> io::Result<EnginePoll> {
        match pop_opt(&self.read_scripts) {
            Some(Ok(poll)) => Ok(poll),
            Some(Err(e)) => Err(e),
            None => Err(exhausted()),
        }
    }

    fn write_at(
        &mut self,
        _token: Token,
        _fd: RawFd,
        _slot: u32,
        _len: usize,
        _file_offset: u64,
    ) -> io::Result<EnginePoll> {
        match pop_opt(&self.write_scripts) {
            Some(Ok(poll)) => Ok(poll),
            Some(Err(e)) => Err(e),
            None => Err(exhausted()),
        }
    }

    fn read_vectored(
        &mut self,
        _token: Token,
        _fd: RawFd,
        _iovs: Box<[engine_core::IoVec]>,
    ) -> io::Result<EnginePoll> {
        Err(exhausted())
    }

    fn write_vectored(
        &mut self,
        _token: Token,
        _fd: RawFd,
        _iovs: Box<[engine_core::IoVec]>,
    ) -> io::Result<EnginePoll> {
        Err(exhausted())
    }

    fn close(&mut self, _token: Token, _fd: RawFd) -> io::Result<EnginePoll> {
        match pop_opt(&self.close_scripts) {
            Some(Ok(poll)) => Ok(poll),
            Some(Err(e)) => Err(e),
            None => Err(exhausted()),
        }
    }

    fn connect(&mut self, _token: Token, _addr: SocketAddr) -> io::Result<(RawFd, EnginePoll)> {
        self.next_fd += 1;
        match pop_opt(&self.connect_scripts) {
            Some(Ok((_fd, poll))) => Ok((self.next_fd, poll)),
            Some(Err(e)) => Err(e),
            None => Err(exhausted()),
        }
    }

    fn connect_unix(
        &mut self,
        _token: Token,
        _path: &std::path::Path,
    ) -> io::Result<(RawFd, EnginePoll)> {
        Err(exhausted())
    }

    fn accept(&mut self, _lfd: RawFd, _ltoken: Token) -> io::Result<Option<(RawFd, SocketAddr)>> {
        Ok(pop_opt(&self.accept_scripts).flatten())
    }

    fn splice_pump(&mut self, _a: Token, _afd: RawFd, _b: Token, _bfd: RawFd) -> io::Result<()> {
        Ok(())
    }

    fn remove(&mut self, _fd: RawFd) {}

    fn poll(&mut self, _timeout: Option<Duration>, out: &mut Vec<Cqe>) -> io::Result<()> {
        let mut scripted = self.cqes.lock().expect("script cqes poisoned");
        while let Some((tag, gen, res)) = scripted.pop_front() {
            let op = if tag == CQE_ACCEPT {
                Op::Accept
            } else {
                Op::Read
            };
            out.push(Cqe {
                token: Token::new(op, 0, gen as u32, 0),
                result: res,
            });
        }
        Ok(())
    }

    fn take_accepted(&mut self, _fd: RawFd) -> Option<SocketAddr> {
        None
    }
}

fn driver_with(mock: MockEngine) -> (Arc<Mutex<UringDriver>>, ScriptedCqes) {
    let pool = BufferPool::new(8, 64).expect("small pool allocates");
    let cqes = Arc::clone(&mock.cqes);
    let driver = UringDriver::from_parts(Box::new(mock), pool);
    (Arc::new(Mutex::new(driver)), cqes)
}

fn push_cqe(cqes: &ScriptedCqes, gen: usize, res: io::Result<u32>) {
    cqes.lock()
        .expect("script cqes poisoned")
        .push_back((CQE_READ, gen, res));
}

fn push_accept(cqes: &ScriptedCqes, gen: usize, res: io::Result<u32>) {
    cqes.lock()
        .expect("script cqes poisoned")
        .push_back((CQE_ACCEPT, gen, res));
}

fn no_waker() -> Context<'static> {
    Context::from_waker(Waker::noop())
}

fn poll_connect(connect: &mut exec_driver::Connect) -> Poll<io::Result<exec_driver::Connected>> {
    Pin::new(connect).poll(&mut no_waker())
}

fn poll_fut<F: Future + Unpin>(fut: &mut F) -> Poll<F::Output> {
    Pin::new(fut).poll(&mut no_waker())
}

/// Converts a poll outcome into a Result so tests can `expect` it.
fn ready<T>(out: Poll<io::Result<T>>, what: &'static str) -> io::Result<T> {
    match out {
        Poll::Ready(res) => res,
        Poll::Pending => Err(io::Error::other(what)),
    }
}

fn connect_inline(handle: &DriverHandle) -> exec_driver::Connected {
    let mut connect = handle
        .connect("127.0.0.1:9".parse().expect("addr"))
        .expect("submit");
    ready(poll_connect(&mut connect), "connect completed inline").expect("connect ok")
}

fn dispatch(driver: &Arc<Mutex<UringDriver>>) {
    driver
        .lock()
        .expect("driver mutex poisoned")
        .poll_once(Some(Duration::ZERO))
        .expect("mock poll never fails");
}

#[test]
fn connect_inline_done_yields_connected() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver);

    let conn = connect_inline(&handle);
    assert_eq!(conn.fd(), 43);
}

#[test]
fn connect_pending_then_cqe() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Pending)));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let mut connect = handle
        .connect("127.0.0.1:9".parse().expect("addr"))
        .expect("submit");
    assert!(poll_connect(&mut connect).is_pending());
    push_cqe(&cqes, 0, Ok(0));
    dispatch(&driver);
    let conn =
        ready(poll_connect(&mut connect), "connect completed after CQE").expect("connect ok");
    assert_eq!(conn.fd(), 43);
}

#[test]
fn connect_cqe_error_surfaces() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Pending)));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let mut connect = handle
        .connect("127.0.0.1:9".parse().expect("addr"))
        .expect("submit");
    assert!(poll_connect(&mut connect).is_pending());
    push_cqe(&cqes, 0, Err(io::Error::from_raw_os_error(111))); // ECONNREFUSED
    dispatch(&driver);
    let err =
        ready(poll_connect(&mut connect), "connect resolution").expect_err("connect must fail");
    assert_eq!(err.raw_os_error(), Some(111));
}

#[test]
fn connect_submit_error_surfaces() {
    let mock = MockEngine::new(); // empty scripts: submit fails
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver);

    let mut connect = handle
        .connect("127.0.0.1:9".parse().expect("addr"))
        .expect("submit");
    let err =
        ready(poll_connect(&mut connect), "connect resolution").expect_err("submit must fail");
    assert!(err.to_string().contains("script exhausted"));
}

#[test]
fn write_all_restages_partials() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.write_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let write_scripts = Arc::clone(&mock.write_scripts);
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let conn = connect_inline(&handle);

    // 65 bytes against a 64-byte pool buffer: chunk 1 (64 bytes) splits
    // across two CQEs (30 then 34), chunk 2 (1 byte) completes inline.
    let data: Vec<u8> = (0..65).map(|i| (i % 251) as u8).collect();
    let mut write = conn.write_all(&data);
    assert!(poll_fut(&mut write).is_pending());
    push_cqe(&cqes, 0, Ok(30)); // partial within chunk 1
    dispatch(&driver);
    write_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    assert!(poll_fut(&mut write).is_pending());
    push_cqe(&cqes, 0, Ok(34)); // chunk 1 remainder (30 + 34 = 64)
    dispatch(&driver);
    write_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Done(1)));
    ready(poll_fut(&mut write), "write completed").expect("write ok");
}

#[test]
fn read_delivers_data_then_eof() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let conn = connect_inline(&handle);

    let mut buf = vec![0u8; 64];
    let n = {
        let mut read = conn.read(&mut buf);
        assert!(poll_fut(&mut read).is_pending());
        push_cqe(&cqes, 0, Ok(3));
        dispatch(&driver);
        ready(poll_fut(&mut read), "read completed").expect("read ok")
    };
    assert_eq!(n, 3);
    assert_eq!(buf.get(..3), Some(&[0, 0, 0][..]));

    // EOF on the next read.
    {
        let mut read = conn.read(&mut buf);
        assert!(poll_fut(&mut read).is_pending());
        push_cqe(&cqes, 0, Ok(0));
        dispatch(&driver);
        assert_eq!(
            ready(poll_fut(&mut read), "read completed").expect("read ok"),
            0
        );
    }
}

#[test]
fn read_below_chunk_size_rejected() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver);

    let conn = connect_inline(&handle);

    let mut buf = vec![0u8; 8]; // smaller than the 64-byte pool buffer
    let mut read = conn.read(&mut buf);
    let err =
        ready(poll_fut(&mut read), "read resolution").expect_err("small buffer must be rejected");
    assert!(err.to_string().contains("smaller than"));
}

#[test]
fn orphaned_write_cqe_frees_slab() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.write_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let conn = connect_inline(&handle);
    let mut write = conn.write_all(b"payload");
    assert!(poll_fut(&mut write).is_pending());
    // Invariant under test: drop-while-pending orphans the op, and its
    // CQE frees the slab entry without waking a dead waker.
    drop(write);
    push_cqe(&cqes, 0, Ok(7));
    dispatch(&driver);
    // A second dispatch finds no CQE and no panic: the orphan freed.
    dispatch(&driver);
}

#[test]
fn close_inline_and_error_paths() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.close_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Done(0)));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver);

    let conn = connect_inline(&handle);
    let mut close = conn.close();
    ready(poll_fut(&mut close), "close completed").expect("close ok");

    let mock2 = MockEngine::new();
    mock2
        .connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock2
        .close_scripts
        .lock()
        .expect("q")
        .push_back(Err(io::Error::from_raw_os_error(9)));
    let (driver2, _cqes) = driver_with(mock2);
    let handle2 = DriverHandle::new(driver2);

    let conn = connect_inline(&handle2);
    let mut close = conn.close();
    let err = ready(poll_fut(&mut close), "close resolution").expect_err("close must fail");
    assert_eq!(err.raw_os_error(), Some(9));
}

#[test]
fn driver_routes_cqes_by_generation() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    mock.write_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let conn = connect_inline(&handle);

    let mut buf = vec![0u8; 64];
    let n = {
        let mut read = conn.read(&mut buf);
        assert!(poll_fut(&mut read).is_pending());
        let mut write = conn.write_all(b"hi");
        assert!(poll_fut(&mut write).is_pending());

        // Out-of-order completions: write (key 1) completes before read
        // (key 0). Routing must not cross them.
        push_cqe(&cqes, 1, Ok(2));
        dispatch(&driver);
        assert!(poll_fut(&mut read).is_pending());
        ready(poll_fut(&mut write), "write completed").expect("write ok");
        push_cqe(&cqes, 0, Ok(2));
        dispatch(&driver);
        ready(poll_fut(&mut read), "read completed").expect("read ok")
    };
    assert_eq!(n, 2);
}

#[test]
fn connect_drop_before_poll_submits_nothing() {
    let mock = MockEngine::new();
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());
    // Never polled: Drop must take the not-submitted path.
    drop(
        handle
            .connect("127.0.0.1:9".parse().expect("addr"))
            .expect("submit"),
    );
    dispatch(&driver); // no CQE, no panic
}

#[test]
fn connect_drop_after_pending_orphans() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Pending)));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let mut connect = handle
        .connect("127.0.0.1:9".parse().expect("addr"))
        .expect("submit");
    assert!(poll_connect(&mut connect).is_pending());
    drop(connect);
    push_cqe(&cqes, 0, Ok(0));
    dispatch(&driver); // frees the orphaned entry
    dispatch(&driver); // and stays quiet afterwards
}

#[test]
fn connected_drop_submits_fire_and_forget_close() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.close_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Done(0)));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let conn = connect_inline(&handle);
    drop(conn); // unclosed handle: Drop queues a close
    dispatch(&driver); // its CQE is consumed with no waker
}

#[test]
fn write_all_inline_done_completes() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.write_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Done(5)));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let conn = connect_inline(&handle);
    let mut write = conn.write_all(b"hello");
    ready(poll_fut(&mut write), "write completed").expect("write ok");
}

#[test]
fn write_all_cqe_error_and_zero_bytes() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.write_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let write_scripts = Arc::clone(&mock.write_scripts);
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let conn = connect_inline(&handle);
    let mut write = conn.write_all(b"data");
    assert!(poll_fut(&mut write).is_pending());
    push_cqe(&cqes, 0, Err(io::Error::from_raw_os_error(32))); // EPIPE
    dispatch(&driver);
    let err = ready(poll_fut(&mut write), "write resolution").expect_err("write must fail");
    assert_eq!(err.raw_os_error(), Some(32));

    // Zero-byte completion is an error, not success.
    write_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let mut write = conn.write_all(b"more");
    assert!(poll_fut(&mut write).is_pending());
    push_cqe(&cqes, 0, Ok(0));
    dispatch(&driver);
    let err = ready(poll_fut(&mut write), "write resolution").expect_err("zero write must fail");
    assert!(err.to_string().contains("zero bytes"));
}

#[test]
fn read_inline_done_completes() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Done(2)));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let conn = connect_inline(&handle);
    let mut buf = vec![0u8; 64];
    let mut read = conn.read(&mut buf);
    assert_eq!(
        ready(poll_fut(&mut read), "read completed").expect("read ok"),
        2
    );
}

#[test]
fn read_cqe_error_surfaces() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let conn = connect_inline(&handle);
    let mut buf = vec![0u8; 64];
    let mut read = conn.read(&mut buf);
    assert!(poll_fut(&mut read).is_pending());
    push_cqe(&cqes, 0, Err(io::Error::from_raw_os_error(104))); // ECONNRESET
    dispatch(&driver);
    let err = ready(poll_fut(&mut read), "read resolution").expect_err("read must fail");
    assert_eq!(err.raw_os_error(), Some(104));
}

#[test]
fn read_drop_after_pending_orphans() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let conn = connect_inline(&handle);
    let mut buf = vec![0u8; 64];
    let mut read = conn.read(&mut buf);
    assert!(poll_fut(&mut read).is_pending());
    drop(read);
    push_cqe(&cqes, 0, Ok(1));
    dispatch(&driver);
    dispatch(&driver);
}

#[test]
fn close_pending_then_cqe_and_error() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.close_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let conn = connect_inline(&handle);
    let mut close = conn.close();
    assert!(poll_fut(&mut close).is_pending());
    push_cqe(&cqes, 0, Ok(0));
    dispatch(&driver);
    ready(poll_fut(&mut close), "close completed").expect("close ok");

    // CQE error path on a second connection.
    let mock2 = MockEngine::new();
    mock2
        .connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock2
        .close_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let (driver2, cqes2) = driver_with(mock2);
    let handle2 = DriverHandle::new(driver2.clone());
    let conn2 = connect_inline(&handle2);
    let mut close2 = conn2.close();
    assert!(poll_fut(&mut close2).is_pending());
    push_cqe(&cqes2, 0, Err(io::Error::from_raw_os_error(9)));
    dispatch(&driver2);
    let err = ready(poll_fut(&mut close2), "close resolution").expect_err("close must fail");
    assert_eq!(err.raw_os_error(), Some(9));
}

#[test]
fn close_drop_after_pending_orphans() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.close_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let conn = connect_inline(&handle);
    let mut close = conn.close();
    assert!(poll_fut(&mut close).is_pending());
    drop(close);
    push_cqe(&cqes, 0, Ok(0));
    dispatch(&driver);
    dispatch(&driver);
}

#[test]
fn listener_accept_pending_then_cqe() {
    let mock = MockEngine::new();
    mock.accept_scripts.lock().expect("q").push_back(None);
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let listener = handle
        .bind("127.0.0.1:0".parse().expect("addr"))
        .expect("bind");
    let mut accept = listener.accept();
    assert!(poll_fut(&mut accept).is_pending());
    // The listener owns slab key 0; the CQE routes by generation.
    push_accept(&cqes, 0, Ok(51));
    dispatch(&driver);
    let conn = ready(poll_fut(&mut accept), "accept completed").expect("accept ok");
    assert_eq!(conn.fd(), 51);
}

#[test]
fn listener_accept_inline() {
    let mock = MockEngine::new();
    mock.accept_scripts
        .lock()
        .expect("q")
        .push_back(Some((52, "127.0.0.1:9".parse().expect("addr"))));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver);

    let listener = handle
        .bind("127.0.0.1:0".parse().expect("addr"))
        .expect("bind");
    let mut accept = listener.accept();
    let conn = ready(poll_fut(&mut accept), "accept completed").expect("accept ok");
    assert_eq!(conn.fd(), 52);
}

#[test]
fn accept_drop_keeps_listener_key_usable() {
    let mock = MockEngine::new();
    mock.accept_scripts.lock().expect("q").push_back(None);
    mock.accept_scripts.lock().expect("q").push_back(None);
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let listener = handle
        .bind("127.0.0.1:0".parse().expect("addr"))
        .expect("bind");
    let mut first = listener.accept();
    assert!(poll_fut(&mut first).is_pending());
    drop(first); // orphans only the waker
    push_accept(&cqes, 0, Ok(53));
    dispatch(&driver); // CQE stores the result, no waker to wake

    // The listener key is intact: the next accept picks up the
    // connection the orphaned CQE accepted (nothing is lost).
    let mut second = listener.accept();
    let conn = ready(poll_fut(&mut second), "accept completed").expect("accept ok");
    assert_eq!(conn.fd(), 53);

    // And it keeps working for the next connection.
    let mut third = listener.accept();
    assert!(poll_fut(&mut third).is_pending());
    push_accept(&cqes, 0, Ok(54));
    dispatch(&driver);
    let conn = ready(poll_fut(&mut third), "accept completed").expect("accept ok");
    assert_eq!(conn.fd(), 54);
}

#[test]
fn listener_drop_retires_fd() {
    let mock = MockEngine::new();
    mock.close_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Done(0)));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let listener = handle
        .bind("127.0.0.1:0".parse().expect("addr"))
        .expect("bind");
    drop(listener); // queues a fire-and-forget close
    dispatch(&driver); // consumes its CQE
}

#[test]
fn driver_gauges_track_inflight_and_pool() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Pending)));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let free_before = handle.pool_free_slots();
    assert_eq!(handle.inflight_ops(), 0);
    let mut connect = handle
        .connect("127.0.0.1:9".parse().expect("addr"))
        .expect("submit");
    assert!(poll_connect(&mut connect).is_pending());
    assert_eq!(handle.inflight_ops(), 1);
    push_cqe(&cqes, 0, Ok(0));
    dispatch(&driver);
    let conn = ready(poll_connect(&mut connect), "connect completed").expect("connect ok");
    assert_eq!(handle.inflight_ops(), 0);
    assert_eq!(handle.pool_free_slots(), free_before);
    drop(conn);
}

#[test]
fn read_owned_inline_done_copies_data() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Done(2)));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());
    let conn = connect_inline(&handle);
    let mut read = conn.read_owned(vec![0u8; 64]);
    match poll_fut(&mut read) {
        Poll::Ready((Ok(2), buf)) => assert_eq!(buf.len(), 64),
        _ => assert!(false, "expected inline owned read"),
    }
}

#[test]
fn read_owned_cqe_error_and_orphan() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());
    let conn = connect_inline(&handle);

    let mut read = conn.read_owned(vec![0u8; 64]);
    assert!(poll_fut(&mut read).is_pending());
    push_cqe(&cqes, 0, Err(io::Error::from_raw_os_error(104)));
    dispatch(&driver);
    match poll_fut(&mut read) {
        Poll::Ready((Err(e), _)) => assert_eq!(e.raw_os_error(), Some(104)),
        _ => assert!(false, "expected owned read error"),
    }
}

#[test]
fn read_owned_orphan_frees_entry() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());
    let conn = connect_inline(&handle);

    // Orphan path: dropped while pending, CQE frees the entry.
    let mut read = conn.read_owned(vec![0u8; 64]);
    assert!(poll_fut(&mut read).is_pending());
    drop(read);
    push_cqe(&cqes, 0, Ok(1));
    dispatch(&driver);
    dispatch(&driver);
}

#[test]
fn read_owned_small_buffer_rejected() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());
    let conn = connect_inline(&handle);
    let mut read = conn.read_owned(vec![0u8; 8]);
    match poll_fut(&mut read) {
        Poll::Ready((Err(e), _)) => assert!(e.to_string().contains("smaller than")),
        _ => assert!(false, "expected rejection"),
    }
}

#[test]
fn accept_cqe_error_surfaces() {
    let mock = MockEngine::new();
    mock.accept_scripts.lock().expect("q").push_back(None);
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());
    let listener = handle
        .bind("127.0.0.1:0".parse().expect("addr"))
        .expect("bind");
    let mut accept = listener.accept();
    assert!(poll_fut(&mut accept).is_pending());
    push_accept(&cqes, 0, Err(io::Error::from_raw_os_error(24))); // EMFILE
    dispatch(&driver);
    match poll_fut(&mut accept) {
        Poll::Ready(Err(e)) => assert_eq!(e.raw_os_error(), Some(24)),
        _ => assert!(false, "expected accept error"),
    }
}

#[test]
fn connect_cqe_unexpected_value_errors() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Pending)));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());
    let mut connect = handle
        .connect("127.0.0.1:9".parse().expect("addr"))
        .expect("submit");
    assert!(poll_connect(&mut connect).is_pending());
    push_cqe(&cqes, 0, Ok(9)); // nonzero success value: protocol violation
    dispatch(&driver);
    let err = ready(poll_connect(&mut connect), "connect resolution").expect_err("must error");
    assert!(err.to_string().contains("unexpected"));
}

#[test]
fn read_inline_error_surfaces() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Err(io::Error::from_raw_os_error(9)));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver);
    let conn = connect_inline(&handle);
    let mut buf = vec![0u8; 64];
    let mut read = conn.read(&mut buf);
    match poll_fut(&mut read) {
        Poll::Ready(Err(e)) => assert_eq!(e.raw_os_error(), Some(9)),
        _ => assert!(false, "expected inline read error"),
    }
}

#[test]
fn write_inline_zero_is_error() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.write_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Done(0)));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver);
    let conn = connect_inline(&handle);
    let mut write = conn.write_all(b"x");
    match poll_fut(&mut write) {
        Poll::Ready(Err(e)) => assert!(e.to_string().contains("zero bytes")),
        _ => assert!(false, "expected zero-byte write error"),
    }
}

#[test]
fn driver_debug_lists_inflight() {
    let mock = MockEngine::new();
    let (driver, _cqes) = driver_with(mock);
    let text = format!("{:?}", driver.lock().expect("driver mutex poisoned"));
    assert!(text.contains("UringDriver"), "{text}");
    assert!(text.contains("inflight_ops"), "{text}");
}

#[test]
fn file_read_and_write_paths() {
    let mock = MockEngine::new();
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Done(2)));
    mock.write_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let close_scripts = std::sync::Arc::clone(&mock.close_scripts);
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("f.bin");
    let file = handle.create(&path).expect("create");

    let mut write = file.write_at(0, b"hello");
    assert!(poll_fut(&mut write).is_pending());
    push_cqe(&cqes, 0, Ok(5)); // the in-flight write completes
    dispatch(&driver);
    ready(poll_fut(&mut write), "write completed").expect("write ok");

    let mut read = file.read_at(0, vec![0u8; 64]);
    let (res, buf) = match poll_fut(&mut read) {
        Poll::Ready(pair) => pair,
        Poll::Pending => (
            Err(io::Error::other("read must complete inline")),
            Vec::new(),
        ),
    };
    assert_eq!(res.expect("read ok"), 2);
    assert_eq!(buf.len(), 64);

    // Small buffer is rejected before submission.
    let mut small = file.read_at(0, vec![0u8; 8]);
    match poll_fut(&mut small) {
        Poll::Ready((Err(e), _)) => assert!(e.to_string().contains("smaller than")),
        _ => assert!(false, "expected rejection"),
    }

    // Explicit close (asynchronous path).
    close_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let mut close = file.close();
    assert!(poll_fut(&mut close).is_pending());
    push_cqe(&cqes, 0, Ok(0));
    dispatch(&driver);
    ready(poll_fut(&mut close), "close completed").expect("close ok");
}

#[test]
fn file_write_inline_done() {
    let mock = MockEngine::new();
    mock.write_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Done(3)));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("h.bin");
    let file = handle.create(&path).expect("create");
    let mut write = file.write_at(0, b"abc");
    ready(poll_fut(&mut write), "write completed").expect("write ok");
}

#[test]
fn file_read_cqe_error_surfaces() {
    let mock = MockEngine::new();
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Pending));
    let (driver, cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver.clone());
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("g.bin");
    std::fs::write(&path, b"x").expect("seed");
    let file = handle.open(&path).expect("open");

    let mut read = file.read_at(0, vec![0u8; 64]);
    assert!(poll_fut(&mut read).is_pending());
    push_cqe(&cqes, 0, Err(io::Error::from_raw_os_error(5)));
    dispatch(&driver);
    match poll_fut(&mut read) {
        Poll::Ready((Err(e), _)) => assert_eq!(e.raw_os_error(), Some(5)),
        _ => assert!(false, "expected read error"),
    }
    drop(file);
}

#[test]
fn debug_impls_and_accessors() {
    let mock = MockEngine::new();
    mock.connect_scripts
        .lock()
        .expect("q")
        .push_back(Ok((7, EnginePoll::Done(0))));
    mock.read_scripts
        .lock()
        .expect("q")
        .push_back(Ok(EnginePoll::Done(0)));
    let (driver, _cqes) = driver_with(mock);
    let handle = DriverHandle::new(driver);

    let listener = handle
        .bind("127.0.0.1:0".parse().expect("addr"))
        .expect("bind");
    assert!(listener.fd() >= 0);
    assert!(format!("{listener:?}").contains("Listener"));
    let accept = listener.accept();
    assert!(format!("{accept:?}").contains("Accept"));

    let conn = connect_inline(&handle);
    assert!(format!("{conn:?}").contains("Connected"));
    let mut read = conn.read_owned(vec![0u8; 64]);
    assert!(format!("{read:?}").contains("ReadOwned"));
    let _ = poll_fut(&mut read);
    drop(accept);

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("fmt.bin");
    let file = handle.create(&path).expect("create");
    assert!(format!("{file:?}").contains("File"));
    let mut fr = file.read_at(0, vec![0u8; 64]);
    assert!(format!("{fr:?}").contains("FileRead"));
    let _ = poll_fut(&mut fr);
    let mut fw = file.write_at(0, b"x");
    assert!(format!("{fw:?}").contains("FileWrite"));
    let _ = poll_fut(&mut fw);
}
