//! # exec-driver
//!
//! IO driver backends for [`exec_core`]. The io_uring backend wraps the
//! estate's [`uring-kit`] substrate (ring lifecycle, registered buffers,
//! completion dispatch) and adapts its completion-based `Engine` trait
//! into futures the executor can poll.
//!
//! Lifecycle model (tokio's slab pattern, adapted to uring-kit tokens):
//! every in-flight op occupies a slab entry indexed by the token's
//! generation field. The entry holds the registered-buffer slot (if any),
//! the waker, and the completion result. Slots are released when the
//! entry is removed: at result pickup (read copies data out first) or at
//! CQE time for orphaned submissions.
//!
//! v0.1 gaps (see PLAN.md M1): dropping a pending op future orphans the
//! submission rather than cancelling it; `Read` requires a caller buffer
//! of at least one registered-buffer chunk (`DEFAULT_BUF_SIZE`).
//!
//! ```no_run
//! use std::sync::{Arc, Mutex};
//! use exec_core::Executor;
//! use exec_driver::{DriverHandle, UringDriver};
//!
//! let driver = Arc::new(Mutex::new(UringDriver::new(64).expect("ring")));
//! let handle = DriverHandle::new(driver.clone());
//! let mut ex = Executor::with_driver(handle.driver());
//! ex.block_on(async {
//!     let conn = handle
//!         .connect("127.0.0.1:8080".parse().expect("addr"))
//!         .expect("submit")
//!         .await
//!         .expect("connect");
//!     conn.write_all(b"ping").await.expect("write");
//! });
//! ```
//!
//! [`uring-kit`]: https://docs.rs/uring-kit

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, IntoRawFd, RawFd};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

pub use exec_core;
use exec_core::Driver;
use uring_kit::token::{Op, Token};
use uring_kit::{BufferPool, Cqe, Engine, Probe, UringEngine};

use uring_kit::Poll as EnginePoll;

#[cfg(feature = "tls")]
pub mod tls;

/// Slab index for operations not yet submitted.
const INVALID_KEY: usize = usize::MAX;
/// Upper bound on in-flight ops: the token's generation field is 24 bits.
const MAX_INFLIGHT: usize = 1 << 24;
/// Default ring size.
pub const DEFAULT_RING_ENTRIES: u32 = 256;
/// Default registered-buffer pool size (slots).
pub const DEFAULT_POOL_CAPACITY: usize = 256;

#[derive(Default)]
struct OpState {
    waker: Option<Waker>,
    result: Option<io::Result<u32>>,
    /// Reserved registered-buffer slot; released when the state is
    /// removed (never while a CQE is outstanding — the kernel owns the
    /// buffer until completion).
    slot: Option<u32>,
}

/// Ring and buffer-pool shape for a driver.
#[derive(Debug, Clone, Copy)]
pub struct UringConfig {
    /// Ring submission entries.
    pub entries: u32,
    /// Registered-buffer slots.
    pub pool_capacity: usize,
    /// Bytes per registered-buffer slot.
    pub buf_size: usize,
    /// Try SQPOLL (kernel-side submission polling) first; falls back
    /// automatically when the probe says the kernel/user denies it.
    pub sqpoll: bool,
}

impl Default for UringConfig {
    fn default() -> Self {
        Self {
            entries: DEFAULT_RING_ENTRIES,
            pool_capacity: DEFAULT_POOL_CAPACITY,
            buf_size: uring_kit::DEFAULT_BUF_SIZE,
            sqpoll: false,
        }
    }
}

/// io_uring driver over [`uring-kit`]: owns the ring, the registered
/// buffer pool, and the completion slab. Single-threaded by contract
/// (the executor owns it; the `Mutex` coordinates op futures on the
/// same thread).
///
/// [`uring-kit`]: https://docs.rs/uring-kit
pub struct UringDriver {
    // `Send` because the `Driver` seam requires it; engines are
    // single-threaded by contract and move between threads only at setup.
    engine: Box<dyn Engine + Send>,
    pool: BufferPool,
    ops: Vec<Option<OpState>>,
    cqes: Vec<Cqe>,
}

impl std::fmt::Debug for UringDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UringDriver")
            .field(
                "inflight_ops",
                &self.ops.iter().filter(|s| s.is_some()).count(),
            )
            .finish()
    }
}

impl UringDriver {
    /// Whether the current kernel can run this backend (probe-gated:
    /// io_uring present and new enough for `CONNECT`).
    #[must_use]
    pub fn available() -> bool {
        match Probe::detect() {
            Ok(probe) => probe.at_least(5, 5),
            Err(_) => false,
        }
    }

    /// Creates a driver with the default pool shape. Wrap the result in
    /// a [`DriverHandle`] to start operations.
    ///
    /// # Errors
    /// Ring creation or buffer-pool registration failure.
    pub fn new(entries: u32) -> io::Result<Self> {
        Self::with_pool(entries, DEFAULT_POOL_CAPACITY, uring_kit::DEFAULT_BUF_SIZE)
    }

    /// Creates a driver with an explicit pool shape.
    ///
    /// # Errors
    /// Ring creation or buffer-pool registration failure.
    pub fn with_pool(entries: u32, pool_capacity: usize, buf_size: usize) -> io::Result<Self> {
        let pool = BufferPool::new(pool_capacity, buf_size)
            .expect("registered buffer pool allocation failed");
        let engine = UringEngine::new(entries, Some(&pool), false)?;
        Ok(Self {
            engine: Box::new(engine) as Box<dyn Engine + Send>,
            pool,
            ops: Vec::new(),
            cqes: Vec::new(),
        })
    }

    /// Builds a driver from configuration: ring shape, pool shape, and
    /// the SQPOLL ladder (try only when permitted; never fail on denial).
    ///
    /// # Errors
    /// Ring creation or buffer-pool registration failure.
    pub fn from_config(config: UringConfig) -> io::Result<Self> {
        let pool = BufferPool::new(config.pool_capacity, config.buf_size)
            .expect("registered buffer pool allocation failed");
        let sqpoll = config.sqpoll && matches!(Probe::detect(), Ok(p) if p.sqpoll_permitted());
        let engine = UringEngine::new_with_flags(
            config.entries,
            Some(&pool),
            uring_kit::uring::UringFlags {
                sqpoll,
                ..uring_kit::uring::UringFlags::default()
            },
        )?;
        Ok(Self {
            engine: Box::new(engine) as Box<dyn Engine + Send>,
            pool,
            ops: Vec::new(),
            cqes: Vec::new(),
        })
    }

    /// Assembles a driver from a prepared engine and pool.
    ///
    /// Test seam: the `Engine` trait exists (per uring-kit's design) so
    /// consumers can fake the transport and drive the completion-slab
    /// state machines deterministically.
    #[must_use]
    pub fn from_parts(engine: Box<dyn Engine + Send>, pool: BufferPool) -> Self {
        Self {
            engine,
            pool,
            ops: Vec::new(),
            cqes: Vec::new(),
        }
    }

    fn token(&self, op: Op, slot: u32, key: usize) -> Token {
        let gen = u32::try_from(key).expect("slab index within token generation width");
        Token::new(op, slot, gen, 0)
    }

    fn alloc(&mut self) -> Option<usize> {
        for (idx, state) in self.ops.iter_mut().enumerate() {
            if state.is_none() {
                *state = Some(OpState::default());
                return Some(idx);
            }
        }
        if self.ops.len() >= MAX_INFLIGHT {
            return None;
        }
        self.ops.push(Some(OpState::default()));
        Some(self.ops.len() - 1)
    }

    fn register_waker(&mut self, key: usize, waker: &Waker) {
        if let Some(Some(state)) = self.ops.get_mut(key) {
            state.waker = Some(waker.clone());
        }
    }

    fn take_result(&mut self, key: usize) -> Option<io::Result<u32>> {
        match self.ops.get_mut(key) {
            Some(Some(state)) => state.result.take(),
            _ => None,
        }
    }

    /// Removes a slab entry, releasing its registered-buffer slot.
    fn free_key(&mut self, key: usize) {
        if let Some(entry) = self.ops.get_mut(key) {
            if let Some(state) = entry.as_mut() {
                if let Some(slot) = state.slot.take() {
                    self.pool.release(slot);
                }
            }
            *entry = None;
        }
    }

    fn stage_slot(&mut self, key: usize, slot: u32) {
        if let Some(Some(state)) = self.ops.get_mut(key) {
            state.slot = Some(slot);
        }
    }
}

impl Driver for UringDriver {
    fn poll_once(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.cqes.clear();
        self.engine.poll(timeout, &mut self.cqes)?;
        // Completion routing is per-token and one CQE per op, so
        // processing order carries no semantics; `pop` avoids the
        // drain-into-new-Vec allocation.
        while let Some(cqe) = self.cqes.pop() {
            let key = usize::try_from(cqe.token.generation()).expect("generation fits in usize");
            // Listener entries are owned by the Listener for its whole
            // lifetime (the engine re-arms accepts with the same token):
            // an orphaned accept CQE must never free them.
            let listener_op = cqe.token.op() == Op::Accept;
            let mut wake_now = None;
            let mut orphan = false;
            if let Some(Some(state)) = self.ops.get_mut(key) {
                if state.result.is_none() {
                    state.result = Some(cqe.result);
                }
                match state.waker.take() {
                    Some(waker) => wake_now = Some(waker),
                    None => orphan = true,
                }
            }
            if orphan && !listener_op {
                // Submission outlived its future: release its resources.
                self.free_key(key);
            }
            if let Some(waker) = wake_now {
                waker.wake();
            }
        }
        Ok(())
    }
}

/// Typed handle to a driver shared between the executor and op futures.
/// Cloneable; the API surface for starting operations.
#[derive(Clone)]
pub struct DriverHandle(pub Arc<Mutex<UringDriver>>);

impl DriverHandle {
    /// Wraps a driver.
    #[must_use]
    pub fn new(driver: Arc<Mutex<UringDriver>>) -> Self {
        Self(driver)
    }

    /// In-flight operations (slab occupancy): ops submitted and not yet
    /// completed/consumed.
    #[must_use]
    pub fn inflight_ops(&self) -> usize {
        self.0
            .lock()
            .expect("driver mutex poisoned")
            .ops
            .iter()
            .filter(|s| s.is_some())
            .count()
    }

    /// Free registered-buffer slots (pool pressure gauge).
    #[must_use]
    pub fn pool_free_slots(&self) -> usize {
        self.0
            .lock()
            .expect("driver mutex poisoned")
            .pool
            .free_slots()
    }

    /// The wrapped driver for [`exec_core::Executor::with_driver`].
    #[must_use]
    pub fn driver(&self) -> Arc<Mutex<dyn Driver>> {
        let concrete: Arc<Mutex<UringDriver>> = Arc::clone(&self.0);
        let driver: Arc<Mutex<dyn Driver>> = concrete;
        driver
    }

    /// Starts a nonblocking connect to `addr`.
    ///
    /// # Errors
    /// Socket creation failure at submission time (returned by the
    /// future otherwise).
    pub fn connect(&self, addr: SocketAddr) -> io::Result<Connect> {
        Ok(Connect {
            driver: Arc::clone(&self.0),
            addr,
            fd: -1,
            key: INVALID_KEY,
            submitted: false,
        })
    }

    /// Opens `path` for reading (the open itself is a blocking syscall;
    /// all IO after it is asynchronous).
    ///
    /// # Errors
    /// Open failure.
    pub fn open(&self, path: &std::path::Path) -> io::Result<File> {
        let file = std::fs::File::open(path)?;
        Ok(File::new(Arc::clone(&self.0), file))
    }

    /// Creates/truncates `path` for writing (blocking open).
    ///
    /// # Errors
    /// Open failure.
    pub fn create(&self, path: &std::path::Path) -> io::Result<File> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(path)?;
        Ok(File::new(Arc::clone(&self.0), file))
    }

    /// Binds a TCP listener on `addr` and registers it with the ring.
    /// The returned [`Listener`] accepts connections; dropping it retires
    /// the listener (fire-and-forget close, like [`Connected`]).
    ///
    /// # Errors
    /// Bind/listen failure, or ring registration failure.
    pub fn bind(&self, addr: SocketAddr) -> io::Result<Listener> {
        let std_listener = uring_kit::tcp_listener(addr, false, 1024)?;
        let fd = std_listener.as_raw_fd();
        let key;
        {
            let mut driver = self.0.lock().expect("driver mutex poisoned");
            key = driver.alloc().expect("in-flight operation table exhausted");
            let token = driver.token(Op::Accept, 0, key);
            if let Err(e) = driver.engine.add_listener(fd, token) {
                driver.free_key(key);
                // std_listener drops here: the fd is closed exactly once.
                return Err(e);
            }
        }
        let local_addr = std_listener.local_addr()?;
        // Registration succeeded: the ring path owns the fd now.
        let _transferred = std_listener.into_raw_fd();
        Ok(Listener {
            driver: Arc::clone(&self.0),
            fd,
            key,
            local_addr,
        })
    }

    /// Readiness-backed driver (epoll/kqueue via mio) for hosts without
    /// io_uring. Same op futures; vectored IO and splice are unsupported
    /// there (documented in uring-kit's MioEngine).
    ///
    /// # Errors
    /// mio poll creation failure.
    #[cfg(feature = "mio-fallback")]
    pub fn new_mio(pool_capacity: usize, buf_size: usize) -> io::Result<Self> {
        let pool = BufferPool::new(pool_capacity, buf_size)
            .expect("registered buffer pool allocation failed");
        let engine = uring_kit::mio_engine::MioEngine::new(&pool)?;
        Ok(Self(Arc::new(Mutex::new(UringDriver::from_parts(
            Box::new(engine),
            pool,
        )))))
    }
}

/// Future for [`UringDriver::connect`]: resolves to a
/// [`Connected`] socket handle.
#[derive(Debug)]
pub struct Connect {
    driver: Arc<Mutex<UringDriver>>,
    addr: SocketAddr,
    fd: RawFd,
    key: usize,
    submitted: bool,
}

impl Drop for Connect {
    fn drop(&mut self) {
        if !self.submitted {
            return;
        }
        // Orphan the submission: poll_once frees the slab entry at CQE
        // time. The fd stays alive until `Connected`'s close path (M1:
        // real cancellation).
        let mut driver = self.driver.lock().expect("driver mutex poisoned");
        if let Some(Some(state)) = driver.ops.get_mut(self.key) {
            state.waker = None;
        }
    }
}

impl Future for Connect {
    type Output = io::Result<Connected>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut driver = this.driver.lock().expect("driver mutex poisoned");
        if !this.submitted {
            let key = driver.alloc().expect("in-flight operation table exhausted");
            let token = driver.token(Op::Connect, 0, key);
            match driver.engine.connect(token, this.addr) {
                Ok((fd, EnginePoll::Done(_))) => {
                    driver.free_key(key);
                    return Poll::Ready(Ok(Connected {
                        fd,
                        driver: Arc::clone(&this.driver),
                        closing: false,
                    }));
                }
                Ok((fd, EnginePoll::Pending)) => {
                    this.fd = fd;
                    this.key = key;
                    this.submitted = true;
                    driver.register_waker(key, cx.waker());
                    return Poll::Pending;
                }
                Err(e) => {
                    driver.free_key(key);
                    return Poll::Ready(Err(e));
                }
            }
        }
        if let Some(res) = driver.take_result(this.key) {
            driver.free_key(this.key);
            this.key = INVALID_KEY;
            return match res {
                Ok(0) => Poll::Ready(Ok(Connected {
                    fd: this.fd,
                    driver: Arc::clone(&this.driver),
                    closing: false,
                })),
                Ok(_) => Poll::Ready(Err(io::Error::other(
                    "connect CQE reported an unexpected value",
                ))),
                Err(e) => Poll::Ready(Err(e)),
            };
        }
        driver.register_waker(this.key, cx.waker());
        Poll::Pending
    }
}

/// An established socket: fd plus the driver it belongs to. IO futures
/// borrow the fd; [`Connected::close`] consumes the handle.
pub struct Connected {
    fd: RawFd,
    driver: Arc<Mutex<UringDriver>>,
    /// Set by `close()`: the `Close` future owns fd retirement, so the
    /// `Drop` fire-and-forget must stay out of the way (it would submit a
    /// SECOND close that lands after the first one closed the fd — EBADF).
    closing: bool,
}

impl Connected {
    /// The kernel file descriptor.
    #[must_use]
    pub fn fd(&self) -> RawFd {
        self.fd
    }

    /// Queues `data` for a full write; resolves when every byte is
    /// acknowledged by the kernel. Partial completions restage the
    /// remainder (one memcpy per chunk — M3 removes it via zero-copy).
    pub fn write_all(&self, data: &[u8]) -> WriteAll {
        WriteAll {
            driver: Arc::clone(&self.driver),
            fd: self.fd,
            data: data.to_vec(),
            written: 0,
            slot: None,
            key: INVALID_KEY,
            submitted: false,
        }
    }

    /// Queues one read with an owned buffer: the buffer comes back with
    /// the result, so the future can be stored across polls (TLS and
    /// other self-driving state machines need this). Same pool-slot
    /// lifecycle and size invariant as [`Connected::read`].
    pub fn read_owned(&self, buf: Vec<u8>) -> ReadOwned {
        ReadOwned {
            driver: Arc::clone(&self.driver),
            fd: self.fd,
            buf: Some(buf),
            slot: None,
            key: INVALID_KEY,
            submitted: false,
        }
    }

    /// Queues one read into `buf`. The buffer must be at least one
    /// registered-buffer chunk (`uring_kit::DEFAULT_BUF_SIZE`); a peer
    /// burst fills the whole slot and a smaller buffer would truncate
    /// silently — v0.1 rejects that invariant at runtime instead (M1:
    /// chunked small-buffer reads). Returns `Ok(0)` on EOF.
    pub fn read<'a>(&'a self, buf: &'a mut [u8]) -> Read<'a> {
        Read {
            driver: Arc::clone(&self.driver),
            fd: self.fd,
            buf,
            slot: None,
            key: INVALID_KEY,
            submitted: false,
        }
    }

    /// Closes the socket; the fd is retired by the kernel on completion.
    pub fn close(mut self) -> Close {
        self.closing = true;
        Close {
            driver: Arc::clone(&self.driver),
            fd: self.fd,
            key: INVALID_KEY,
            submitted: false,
        }
    }
}

impl Drop for Connected {
    fn drop(&mut self) {
        if self.closing {
            // `close()` handed fd retirement to the `Close` future.
            return;
        }
        // Fire-and-forget close when the handle is dropped unclosed: the
        // close CQE frees its slab entry via poll_once (no waker).
        // v0.1 contract: no ops in flight when dropping unclosed.
        let mut driver = self.driver.lock().expect("driver mutex poisoned");
        if let Some(key) = driver.alloc() {
            let token = driver.token(Op::Close, 0, key);
            if let Ok(EnginePoll::Done(_)) = driver.engine.close(token, self.fd) {
                driver.free_key(key); // inline close (readiness backend)
            }
        }
    }
}

impl std::fmt::Debug for Connected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connected").field("fd", &self.fd).finish()
    }
}

/// Future for [`Connected::write_all`].
pub struct WriteAll {
    driver: Arc<Mutex<UringDriver>>,
    fd: RawFd,
    data: Vec<u8>,
    written: usize,
    slot: Option<u32>,
    key: usize,
    /// An SQE for the current chunk is in flight: poll only for its CQE,
    /// never resubmit (a resubmit writes the same bytes twice).
    submitted: bool,
}

impl Drop for WriteAll {
    fn drop(&mut self) {
        let mut driver = self.driver.lock().expect("driver mutex poisoned");
        if self.key == INVALID_KEY {
            // Never submitted: release any uncommitted slot.
            driver.free_key(self.key);
        } else {
            // Orphan an in-flight submission: poll_once frees the slab
            // entry (and its registered-buffer slot) at CQE time, when
            // the kernel has let go of the buffer.
            if let Some(Some(state)) = driver.ops.get_mut(self.key) {
                state.waker = None;
            }
        }
    }
}

impl Future for WriteAll {
    type Output = io::Result<()>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut driver = this.driver.lock().expect("driver mutex poisoned");
        loop {
            if this.written == this.data.len() {
                driver.free_key(this.key);
                this.key = INVALID_KEY;
                return Poll::Ready(Ok(()));
            }
            if let Some(res) = driver.take_result(this.key) {
                this.submitted = false;
                match res {
                    Ok(n) => {
                        if n == 0 {
                            driver.free_key(this.key);
                            this.key = INVALID_KEY;
                            return Poll::Ready(Err(io::Error::other(
                                "write completed with zero bytes",
                            )));
                        }
                        this.written += n as usize;
                        continue;
                    }
                    Err(e) => {
                        driver.free_key(this.key);
                        this.key = INVALID_KEY;
                        return Poll::Ready(Err(e));
                    }
                }
            }
            if this.submitted {
                // An SQE for this chunk is in flight: wait for its CQE,
                // never resubmit (a resubmit writes the same bytes twice).
                driver.register_waker(this.key, cx.waker());
                return Poll::Pending;
            }
            let slot = match this.slot {
                Some(slot) => slot,
                None => {
                    let slot = driver
                        .pool
                        .take()
                        .expect("registered buffer pool exhausted");
                    this.slot = Some(slot);
                    slot
                }
            };
            if this.key == INVALID_KEY {
                let key = driver.alloc().expect("in-flight operation table exhausted");
                this.key = key;
            }
            driver.stage_slot(this.key, slot);
            // Stage the next chunk of unconfirmed data into the slot.
            let remaining = this.data.len() - this.written;
            let chunk = remaining.min(driver.pool.buf_size());
            {
                let src = this
                    .data
                    .get(this.written..this.written + chunk)
                    .expect("chunk within data bounds");
                let dst = driver
                    .pool
                    .slot_mut(slot)
                    .get_mut(..chunk)
                    .expect("chunk within pool buffer");
                dst.copy_from_slice(src);
            }
            let token = driver.token(Op::Write, slot, this.key);
            match driver.engine.write(token, this.fd, slot, chunk, 0) {
                Ok(EnginePoll::Done(n)) => {
                    if n == 0 {
                        driver.free_key(this.key);
                        this.key = INVALID_KEY;
                        return Poll::Ready(Err(io::Error::other(
                            "write completed with zero bytes",
                        )));
                    }
                    this.written += n as usize;
                }
                Ok(EnginePoll::Pending) => {
                    this.submitted = true;
                    driver.register_waker(this.key, cx.waker());
                    return Poll::Pending;
                }
                Err(e) => {
                    driver.free_key(this.key);
                    this.key = INVALID_KEY;
                    return Poll::Ready(Err(e));
                }
            }
        }
    }
}

/// Future for [`Connected::read`].
#[derive(Debug)]
pub struct Read<'a> {
    driver: Arc<Mutex<UringDriver>>,
    fd: RawFd,
    buf: &'a mut [u8],
    slot: Option<u32>,
    key: usize,
    submitted: bool,
}

impl Drop for Read<'_> {
    fn drop(&mut self) {
        let mut driver = self.driver.lock().expect("driver mutex poisoned");
        if self.key == INVALID_KEY {
            driver.free_key(self.key);
        } else {
            // Orphan an in-flight read: slot released at CQE time (see
            // WriteAll::drop).
            if let Some(Some(state)) = driver.ops.get_mut(self.key) {
                state.waker = None;
            }
        }
    }
}

impl Future for Read<'_> {
    type Output = io::Result<usize>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut driver = this.driver.lock().expect("driver mutex poisoned");
        if this.submitted {
            if let Some(res) = driver.take_result(this.key) {
                return match res {
                    Ok(n) => {
                        let n = n as usize;
                        if n > 0 {
                            let src = driver
                                .pool
                                .slot(this.slot.expect("slot held while reading"));
                            let dst = this
                                .buf
                                .get_mut(..n)
                                .expect("kernel read within caller buffer");
                            dst.copy_from_slice(
                                src.get(..n).expect("kernel read within pool buffer"),
                            );
                        }
                        driver.free_key(this.key);
                        this.key = INVALID_KEY;
                        Poll::Ready(Ok(n))
                    }
                    Err(e) => {
                        driver.free_key(this.key);
                        this.key = INVALID_KEY;
                        Poll::Ready(Err(e))
                    }
                };
            }
            driver.register_waker(this.key, cx.waker());
            return Poll::Pending;
        }
        let slot = driver
            .pool
            .take()
            .expect("registered buffer pool exhausted");
        this.slot = Some(slot);
        if this.buf.len() < driver.pool.buf_size() {
            driver.pool.release(slot);
            this.slot = None;
            return Poll::Ready(Err(io::Error::other(
                "read buffer smaller than one registered-buffer chunk; \
                 v0.1 requires buffers of at least uring_kit::DEFAULT_BUF_SIZE",
            )));
        }
        let key = driver.alloc().expect("in-flight operation table exhausted");
        this.key = key;
        driver.stage_slot(key, slot);
        let token = driver.token(Op::Read, slot, key);
        match driver.engine.read(token, this.fd, slot) {
            Ok(EnginePoll::Done(n)) => {
                let n = n as usize;
                if n > 0 {
                    let src = driver.pool.slot(slot);
                    let dst = this
                        .buf
                        .get_mut(..n)
                        .expect("inline read within caller buffer");
                    dst.copy_from_slice(src.get(..n).expect("inline read within pool buffer"));
                }
                driver.free_key(key);
                this.key = INVALID_KEY;
                Poll::Ready(Ok(n))
            }
            Ok(EnginePoll::Pending) => {
                this.submitted = true;
                driver.register_waker(key, cx.waker());
                Poll::Pending
            }
            Err(e) => {
                driver.free_key(key);
                this.key = INVALID_KEY;
                Poll::Ready(Err(e))
            }
        }
    }
}

/// Future for [`Connected::close`].
#[derive(Debug)]
pub struct Close {
    driver: Arc<Mutex<UringDriver>>,
    fd: RawFd,
    key: usize,
    submitted: bool,
}

impl Drop for Close {
    fn drop(&mut self) {
        if !self.submitted {
            return;
        }
        let mut driver = self.driver.lock().expect("driver mutex poisoned");
        if let Some(Some(state)) = driver.ops.get_mut(self.key) {
            state.waker = None;
        }
    }
}

impl Future for Close {
    type Output = io::Result<()>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut driver = this.driver.lock().expect("driver mutex poisoned");
        if !this.submitted {
            let key = driver.alloc().expect("in-flight operation table exhausted");
            this.key = key;
            let token = driver.token(Op::Close, 0, key);
            match driver.engine.close(token, this.fd) {
                Ok(EnginePoll::Done(_)) => {
                    driver.free_key(key);
                    this.key = INVALID_KEY;
                    return Poll::Ready(Ok(()));
                }
                Ok(EnginePoll::Pending) => {
                    this.submitted = true;
                    driver.register_waker(key, cx.waker());
                    return Poll::Pending;
                }
                Err(e) => {
                    driver.free_key(key);
                    this.key = INVALID_KEY;
                    return Poll::Ready(Err(e));
                }
            }
        }
        if let Some(res) = driver.take_result(this.key) {
            driver.free_key(this.key);
            this.key = INVALID_KEY;
            return match res {
                Ok(_) => Poll::Ready(Ok(())),
                Err(e) => Poll::Ready(Err(e)),
            };
        }
        driver.register_waker(this.key, cx.waker());
        Poll::Pending
    }
}

/// A bound TCP listener registered with the ring. Accept connections
/// with [`Listener::accept`]; dropping retires the listener.
pub struct Listener {
    driver: Arc<Mutex<UringDriver>>,
    fd: RawFd,
    key: usize,
    local_addr: SocketAddr,
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listener").field("fd", &self.fd).finish()
    }
}

impl Listener {
    /// The kernel file descriptor.
    #[must_use]
    pub fn fd(&self) -> RawFd {
        self.fd
    }

    /// The bound address (real port when bound to port 0).
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Waits for the next connection. v0.1 contract: one outstanding
    /// accept per listener (the slab entry is shared and re-armed by the
    /// engine after each completion).
    pub fn accept(&self) -> Accept {
        Accept {
            driver: Arc::clone(&self.driver),
            fd: self.fd,
            key: self.key,
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let mut driver = self.driver.lock().expect("driver mutex poisoned");
        driver.engine.remove(self.fd);
        if let Some(key) = driver.alloc() {
            let token = driver.token(Op::Close, 0, key);
            let _ = driver.engine.close(token, self.fd);
        }
        driver.free_key(self.key);
    }
}

/// Future for [`Listener::accept`]: resolves to the accepted
/// [`Connected`] socket.
pub struct Accept {
    driver: Arc<Mutex<UringDriver>>,
    fd: RawFd,
    key: usize,
}

impl std::fmt::Debug for Accept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Accept").field("fd", &self.fd).finish()
    }
}

impl Drop for Accept {
    fn drop(&mut self) {
        // Orphan, never free: the slab entry belongs to the listener and
        // the engine keeps the accept SQE armed. The CQE path clears it.
        let mut driver = self.driver.lock().expect("driver mutex poisoned");
        if let Some(Some(state)) = driver.ops.get_mut(self.key) {
            state.waker = None;
        }
    }
}

impl Future for Accept {
    type Output = io::Result<Connected>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut driver = this.driver.lock().expect("driver mutex poisoned");
        if let Some(res) = driver.take_result(this.key) {
            return match res {
                Ok(fd) => {
                    let fd = fd as RawFd;
                    let _peer = driver.engine.take_accepted(fd);
                    Poll::Ready(Ok(Connected {
                        fd,
                        driver: Arc::clone(&this.driver),
                        closing: false,
                    }))
                }
                Err(e) => Poll::Ready(Err(e)),
            };
        }
        let token = driver.token(Op::Accept, 0, this.key);
        match driver.engine.accept(this.fd, token) {
            Ok(Some((fd, _addr))) => {
                let _peer = driver.engine.take_accepted(fd);
                Poll::Ready(Ok(Connected {
                    fd,
                    driver: Arc::clone(&this.driver),
                    closing: false,
                }))
            }
            Ok(None) => {
                driver.register_waker(this.key, cx.waker());
                Poll::Pending
            }
            Err(e) => Poll::Ready(Err(e)),
        }
    }
}

/// Future for [`Connected::read_owned`]: resolves to
/// `(io::Result<bytes>, buffer)`, always returning the buffer.
pub struct ReadOwned {
    driver: Arc<Mutex<UringDriver>>,
    fd: RawFd,
    buf: Option<Vec<u8>>,
    slot: Option<u32>,
    key: usize,
    submitted: bool,
}

impl std::fmt::Debug for ReadOwned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadOwned").field("fd", &self.fd).finish()
    }
}

impl Drop for ReadOwned {
    fn drop(&mut self) {
        let mut driver = self.driver.lock().expect("driver mutex poisoned");
        if self.key == INVALID_KEY {
            driver.free_key(self.key);
        } else if let Some(Some(state)) = driver.ops.get_mut(self.key) {
            // Orphan: the CQE path releases the slot (kernel owns it).
            state.waker = None;
        }
    }
}

impl Future for ReadOwned {
    type Output = (io::Result<usize>, Vec<u8>);

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut driver = this.driver.lock().expect("driver mutex poisoned");
        let buf = this.buf.take().unwrap_or_default();
        if this.submitted {
            if let Some(res) = driver.take_result(this.key) {
                let n = match res {
                    Ok(n) => n as usize,
                    Err(e) => {
                        driver.free_key(this.key);
                        this.key = INVALID_KEY;
                        this.buf = Some(buf);
                        return Poll::Ready((Err(e), Vec::new()));
                    }
                };
                if n > 0 {
                    let src = driver
                        .pool
                        .slot(this.slot.expect("slot held while reading"));
                    let cap = buf.len().min(n);
                    let mut out = buf;
                    match out.get_mut(..cap) {
                        Some(dst) => {
                            dst.copy_from_slice(
                                src.get(..cap).expect("kernel read within pool buffer"),
                            );
                        }
                        None => {
                            driver.free_key(this.key);
                            this.key = INVALID_KEY;
                            return Poll::Ready((
                                Err(io::Error::other("kernel read exceeds caller buffer")),
                                Vec::new(),
                            ));
                        }
                    }
                    driver.free_key(this.key);
                    this.key = INVALID_KEY;
                    return Poll::Ready((Ok(n), out));
                }
                driver.free_key(this.key);
                this.key = INVALID_KEY;
                return Poll::Ready((Ok(0), buf));
            }
            driver.register_waker(this.key, cx.waker());
            this.buf = Some(buf);
            return Poll::Pending;
        }
        let slot = driver
            .pool
            .take()
            .expect("registered buffer pool exhausted");
        this.slot = Some(slot);
        if buf.len() < driver.pool.buf_size() {
            driver.pool.release(slot);
            this.slot = None;
            this.buf = Some(buf);
            return Poll::Ready((
                Err(io::Error::other(
                    "read buffer smaller than one registered-buffer chunk",
                )),
                Vec::new(),
            ));
        }
        let key = driver.alloc().expect("in-flight operation table exhausted");
        this.key = key;
        driver.stage_slot(key, slot);
        let token = driver.token(Op::Read, slot, key);
        match driver.engine.read(token, this.fd, slot) {
            Ok(EnginePoll::Done(n)) => {
                let n = n as usize;
                let mut out = buf;
                if n > 0 {
                    let src = driver.pool.slot(slot);
                    let cap = out.len().min(n);
                    match out.get_mut(..cap) {
                        Some(dst) => {
                            dst.copy_from_slice(
                                src.get(..cap).expect("inline read within pool buffer"),
                            );
                        }
                        None => {
                            driver.free_key(key);
                            return Poll::Ready((
                                Err(io::Error::other("kernel read exceeds caller buffer")),
                                Vec::new(),
                            ));
                        }
                    }
                }
                driver.free_key(key);
                this.key = INVALID_KEY;
                Poll::Ready((Ok(n), out))
            }
            Ok(EnginePoll::Pending) => {
                this.submitted = true;
                this.buf = Some(buf);
                driver.register_waker(key, cx.waker());
                Poll::Pending
            }
            Err(e) => {
                driver.free_key(key);
                this.key = INVALID_KEY;
                this.buf = Some(buf);
                Poll::Ready((Err(e), Vec::new()))
            }
        }
    }
}

/// An open file owned by the driver: positional IO routed through the ring.
pub struct File {
    driver: Arc<Mutex<UringDriver>>,
    fd: RawFd,
}

impl std::fmt::Debug for File {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("File").field("fd", &self.fd).finish()
    }
}

impl File {
    fn new(driver: Arc<Mutex<UringDriver>>, file: std::fs::File) -> Self {
        Self {
            driver,
            fd: file.into_raw_fd(),
        }
    }

    /// The kernel file descriptor.
    #[must_use]
    pub fn fd(&self) -> RawFd {
        self.fd
    }

    /// Positional read of up to `buf.len()` bytes at `offset`; the buffer
    /// comes back with the result. Requires `buf.len()` >= one pool chunk.
    pub fn read_at(&self, offset: u64, buf: Vec<u8>) -> FileRead {
        FileRead {
            driver: Arc::clone(&self.driver),
            fd: self.fd,
            file_offset: offset,
            buf: Some(buf),
            slot: None,
            key: INVALID_KEY,
            submitted: false,
        }
    }

    /// Positional write of all `data` at `offset`, chunked by pool size.
    pub fn write_at(&self, offset: u64, data: &[u8]) -> FileWrite {
        FileWrite {
            driver: Arc::clone(&self.driver),
            fd: self.fd,
            data: data.to_vec(),
            written: 0,
            file_offset: offset,
            slot: None,
            key: INVALID_KEY,
            submitted: false,
        }
    }

    /// Closes the file (asynchronous fd retirement, like sockets).
    pub fn close(self) -> Close {
        let file = std::mem::ManuallyDrop::new(self);
        Close {
            driver: Arc::clone(&file.driver),
            fd: file.fd,
            key: INVALID_KEY,
            submitted: false,
        }
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let mut driver = self.driver.lock().expect("driver mutex poisoned");
        if let Some(key) = driver.alloc() {
            let token = driver.token(Op::Close, 0, key);
            if let Ok(EnginePoll::Done(_)) = driver.engine.close(token, self.fd) {
                driver.free_key(key); // inline close (readiness backend)
            } // otherwise the CQE path frees
        }
    }
}

/// Future for [`File::read_at`].
pub struct FileRead {
    driver: Arc<Mutex<UringDriver>>,
    fd: RawFd,
    file_offset: u64,
    buf: Option<Vec<u8>>,
    slot: Option<u32>,
    key: usize,
    submitted: bool,
}

impl std::fmt::Debug for FileRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileRead").field("fd", &self.fd).finish()
    }
}

impl Drop for FileRead {
    fn drop(&mut self) {
        let mut driver = self.driver.lock().expect("driver mutex poisoned");
        if self.key == INVALID_KEY {
            driver.free_key(self.key);
        } else if let Some(Some(state)) = driver.ops.get_mut(self.key) {
            state.waker = None;
        }
    }
}

impl Future for FileRead {
    type Output = (io::Result<usize>, Vec<u8>);

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut driver = this.driver.lock().expect("driver mutex poisoned");
        let buf = this.buf.take().unwrap_or_default();
        if this.submitted {
            if let Some(res) = driver.take_result(this.key) {
                return match res {
                    Ok(n) => {
                        let n = n as usize;
                        let mut out = buf;
                        if n > 0 {
                            let src = driver.pool.slot(this.slot.expect("slot held"));
                            let cap = out.len().min(n);
                            match out.get_mut(..cap) {
                                Some(dst) => {
                                    dst.copy_from_slice(src.get(..cap).expect("within pool buffer"))
                                }
                                None => {
                                    driver.free_key(this.key);
                                    this.key = INVALID_KEY;
                                    return Poll::Ready((
                                        Err(io::Error::other("kernel read exceeds buffer")),
                                        Vec::new(),
                                    ));
                                }
                            }
                        }
                        driver.free_key(this.key);
                        this.key = INVALID_KEY;
                        Poll::Ready((Ok(n), out))
                    }
                    Err(e) => {
                        driver.free_key(this.key);
                        this.key = INVALID_KEY;
                        Poll::Ready((Err(e), Vec::new()))
                    }
                };
            }
            driver.register_waker(this.key, cx.waker());
            this.buf = Some(buf);
            return Poll::Pending;
        }
        let slot = driver
            .pool
            .take()
            .expect("registered buffer pool exhausted");
        this.slot = Some(slot);
        if buf.len() < driver.pool.buf_size() {
            driver.pool.release(slot);
            this.slot = None;
            this.buf = Some(buf);
            return Poll::Ready((
                Err(io::Error::other(
                    "file read buffer smaller than one pool chunk",
                )),
                Vec::new(),
            ));
        }
        let key = driver.alloc().expect("in-flight operation table exhausted");
        this.key = key;
        driver.stage_slot(key, slot);
        let token = driver.token(Op::Read, slot, key);
        match driver
            .engine
            .read_at(token, this.fd, slot, this.file_offset)
        {
            Ok(EnginePoll::Done(n)) => {
                let n = n as usize;
                let mut out = buf;
                if n > 0 {
                    let src = driver.pool.slot(slot);
                    let cap = out.len().min(n);
                    if let Some(dst) = out.get_mut(..cap) {
                        dst.copy_from_slice(src.get(..cap).expect("within pool buffer"));
                    }
                }
                driver.free_key(key);
                this.key = INVALID_KEY;
                Poll::Ready((Ok(n), out))
            }
            Ok(EnginePoll::Pending) => {
                this.submitted = true;
                this.buf = Some(buf);
                driver.register_waker(key, cx.waker());
                Poll::Pending
            }
            Err(e) => {
                driver.free_key(key);
                this.key = INVALID_KEY;
                this.buf = Some(buf);
                Poll::Ready((Err(e), Vec::new()))
            }
        }
    }
}

/// Future for [`File::write_at`].
pub struct FileWrite {
    driver: Arc<Mutex<UringDriver>>,
    fd: RawFd,
    data: Vec<u8>,
    written: usize,
    file_offset: u64,
    slot: Option<u32>,
    key: usize,
    submitted: bool,
}

impl std::fmt::Debug for FileWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileWrite").field("fd", &self.fd).finish()
    }
}

impl Drop for FileWrite {
    fn drop(&mut self) {
        let mut driver = self.driver.lock().expect("driver mutex poisoned");
        if self.key == INVALID_KEY {
            driver.free_key(self.key);
        } else if let Some(Some(state)) = driver.ops.get_mut(self.key) {
            state.waker = None;
        }
    }
}

impl Future for FileWrite {
    type Output = io::Result<()>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut driver = this.driver.lock().expect("driver mutex poisoned");
        loop {
            if this.written == this.data.len() {
                driver.free_key(this.key);
                this.key = INVALID_KEY;
                return Poll::Ready(Ok(()));
            }
            if let Some(res) = driver.take_result(this.key) {
                this.submitted = false;
                match res {
                    Ok(0) => {
                        driver.free_key(this.key);
                        this.key = INVALID_KEY;
                        return Poll::Ready(Err(io::Error::other("zero-byte file write")));
                    }
                    Ok(n) => {
                        this.written += n as usize;
                        this.file_offset += u64::from(n);
                        continue;
                    }
                    Err(e) => {
                        driver.free_key(this.key);
                        this.key = INVALID_KEY;
                        return Poll::Ready(Err(e));
                    }
                }
            }
            if this.submitted {
                driver.register_waker(this.key, cx.waker());
                return Poll::Pending;
            }
            let slot = match this.slot {
                Some(slot) => slot,
                None => {
                    let slot = driver
                        .pool
                        .take()
                        .expect("registered buffer pool exhausted");
                    this.slot = Some(slot);
                    slot
                }
            };
            if this.key == INVALID_KEY {
                let key = driver.alloc().expect("in-flight operation table exhausted");
                this.key = key;
            }
            driver.stage_slot(this.key, slot);
            let remaining = this.data.len() - this.written;
            let chunk = remaining.min(driver.pool.buf_size());
            {
                let src = this
                    .data
                    .get(this.written..this.written + chunk)
                    .expect("chunk within data");
                let dst = driver
                    .pool
                    .slot_mut(slot)
                    .get_mut(..chunk)
                    .expect("chunk within pool buffer");
                dst.copy_from_slice(src);
            }
            let token = driver.token(Op::Write, slot, this.key);
            match driver
                .engine
                .write_at(token, this.fd, slot, chunk, this.file_offset)
            {
                Ok(EnginePoll::Done(n)) => {
                    if n == 0 {
                        driver.free_key(this.key);
                        this.key = INVALID_KEY;
                        return Poll::Ready(Err(io::Error::other("zero-byte file write")));
                    }
                    this.written += n as usize;
                    this.file_offset += u64::from(n);
                }
                Ok(EnginePoll::Pending) => {
                    this.submitted = true;
                    driver.register_waker(this.key, cx.waker());
                    return Poll::Pending;
                }
                Err(e) => {
                    driver.free_key(this.key);
                    this.key = INVALID_KEY;
                    return Poll::Ready(Err(e));
                }
            }
        }
    }
}
