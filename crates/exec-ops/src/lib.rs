//! # exec-ops
//!
//! Runtime-neutral IO operation futures, generic over an [`OpContext`]:
//! everything a future needs from a driver (a completion slab, a
//! registered-buffer pool, submission calls). Implementations live in
//! `exec-driver` (io_uring) and its portable file engine, so one `File`
//! future drives several engines.
//!
//! The engine vocabulary is [`estate_engine_core`]: tokens, vectors and
//! the completion poll type.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

pub use engine_core::engine::Poll as ValuePoll;
pub use engine_core::token::Token;
pub use engine_core::RawFd;

/// Slab index for operations not yet submitted.
const INVALID_KEY: usize = usize::MAX;

/// What an op future needs from a driver.
///
/// Implementors own the completion slab, the buffer pool and the engine.
/// All methods are object-safe so futures can hold
/// `Arc<Mutex<dyn OpContext + Send>>`.
pub trait OpContext {
    /// Allocates a completion slot (slab key).
    fn alloc(&mut self) -> Option<usize>;
    /// Frees a completion slot (and any buffer it still owns).
    fn free_key(&mut self, key: usize);
    /// Registers the waker for a pending op.
    fn register_waker(&mut self, key: usize, waker: &Waker);
    /// Takes a delivered completion result.
    fn take_result(&mut self, key: usize) -> Option<io::Result<u32>>;
    /// Reserves a registered-buffer slot.
    fn buffer_take(&mut self) -> Option<u32>;
    /// Releases a buffer slot.
    fn buffer_release(&mut self, slot: u32);
    /// Size of one buffer slot.
    fn buffer_size(&self) -> usize;
    /// Reads buffer slot contents.
    fn buffer(&self, slot: u32) -> &[u8];
    /// Mutates buffer slot contents.
    fn buffer_mut(&mut self, slot: u32) -> &mut [u8];
    /// Records which buffer slot belongs to a completion slot.
    fn stage_slot(&mut self, key: usize, slot: u32);
    /// Marks a pending op as abandoned: its completion releases the
    /// resources without waking anyone.
    fn orphan(&mut self, key: usize);
    /// Submits a positional read: `Ok(Some(n))` completed inline,
    /// `Ok(None)` in flight.
    ///
    /// # Errors
    /// Submission failure.
    fn submit_read_at(
        &mut self,
        token: Token,
        fd: RawFd,
        slot: u32,
        offset: u64,
    ) -> io::Result<Option<u32>>;
    /// Submits a positional write: `Ok(Some(n))` completed inline,
    /// `Ok(None)` in flight.
    ///
    /// # Errors
    /// Submission failure.
    fn submit_write_at(
        &mut self,
        token: Token,
        fd: RawFd,
        slot: u32,
        len: usize,
        offset: u64,
    ) -> io::Result<Option<u32>>;
}

/// Future for a positional read with an owned buffer: resolves to
/// `(io::Result<bytes>, buffer)`, always returning the buffer.
pub struct FileRead {
    ctx: Arc<Mutex<dyn OpContext + Send>>,
    fd: RawFd,
    file_offset: u64,
    buf: Option<Vec<u8>>,
    slot: Option<u32>,
    key: usize,
    submitted: bool,
}

impl FileRead {
    /// Creates the future for `fd` at `offset` with an owned buffer.
    /// The buffer must hold at least one full pool slot.
    #[must_use]
    pub fn new(
        ctx: Arc<Mutex<dyn OpContext + Send>>,
        fd: RawFd,
        offset: u64,
        buf: Vec<u8>,
    ) -> Self {
        Self {
            ctx,
            fd,
            file_offset: offset,
            buf: Some(buf),
            slot: None,
            key: INVALID_KEY,
            submitted: false,
        }
    }
}

impl std::fmt::Debug for FileRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileRead").field("fd", &self.fd).finish()
    }
}

impl Drop for FileRead {
    fn drop(&mut self) {
        let mut ctx = self.ctx.lock().expect("op context mutex poisoned");
        if self.key == INVALID_KEY {
            ctx.free_key(self.key);
        } else {
            // Orphan: the CQE path releases the slot once the kernel
            // lets go of the buffer.
            ctx.orphan(self.key);
        }
    }
}

impl Future for FileRead {
    type Output = (io::Result<usize>, Vec<u8>);

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut ctx = this.ctx.lock().expect("op context mutex poisoned");
        let buf = this.buf.take().unwrap_or_default();
        if this.submitted {
            if let Some(res) = ctx.take_result(this.key) {
                return match res {
                    Ok(n) => {
                        let n = n as usize;
                        let mut out = buf;
                        if n > 0 {
                            let cap = out.len().min(n);
                            let src = ctx.buffer(this.slot.expect("slot held")).to_vec();
                            match out.get_mut(..cap) {
                                Some(dst) => {
                                    dst.copy_from_slice(src.get(..cap).expect("within pool buffer"))
                                }
                                None => {
                                    ctx.free_key(this.key);
                                    this.key = INVALID_KEY;
                                    return Poll::Ready((
                                        Err(io::Error::other("kernel read exceeds buffer")),
                                        Vec::new(),
                                    ));
                                }
                            }
                        }
                        ctx.free_key(this.key);
                        this.key = INVALID_KEY;
                        Poll::Ready((Ok(n), out))
                    }
                    Err(e) => {
                        ctx.free_key(this.key);
                        this.key = INVALID_KEY;
                        Poll::Ready((Err(e), Vec::new()))
                    }
                };
            }
            ctx.register_waker(this.key, cx.waker());
            this.buf = Some(buf);
            return Poll::Pending;
        }
        let slot = ctx.buffer_take().expect("registered buffer pool exhausted");
        this.slot = Some(slot);
        if buf.len() < ctx.buffer_size() {
            ctx.buffer_release(slot);
            this.slot = None;
            this.buf = Some(buf);
            return Poll::Ready((
                Err(io::Error::other(
                    "file read buffer smaller than one pool chunk",
                )),
                Vec::new(),
            ));
        }
        let key = ctx.alloc().expect("in-flight operation table exhausted");
        this.key = key;
        ctx.stage_slot(key, slot);
        let token = Token::new(engine_core::token::Op::Read, slot, key_into_u32(key), 0);
        match ctx.submit_read_at(token, this.fd, slot, this.file_offset) {
            Ok(Some(n)) => {
                let n = n as usize;
                let mut out = buf;
                if n > 0 {
                    let cap = out.len().min(n);
                    let src = ctx.buffer(slot).to_vec();
                    if let Some(dst) = out.get_mut(..cap) {
                        dst.copy_from_slice(src.get(..cap).expect("within pool buffer"));
                    }
                }
                ctx.free_key(key);
                this.key = INVALID_KEY;
                Poll::Ready((Ok(n), out))
            }
            Ok(None) => {
                this.submitted = true;
                this.buf = Some(buf);
                ctx.register_waker(key, cx.waker());
                Poll::Pending
            }
            Err(e) => {
                ctx.free_key(key);
                this.key = INVALID_KEY;
                this.buf = Some(buf);
                Poll::Ready((Err(e), Vec::new()))
            }
        }
    }
}

/// Future for a positional write of a whole buffer, chunked by pool size.
pub struct FileWrite {
    ctx: Arc<Mutex<dyn OpContext + Send>>,
    fd: RawFd,
    data: Vec<u8>,
    written: usize,
    file_offset: u64,
    slot: Option<u32>,
    key: usize,
    submitted: bool,
}

impl FileWrite {
    /// Creates the future writing all of `data` at `offset`.
    #[must_use]
    pub fn new(ctx: Arc<Mutex<dyn OpContext + Send>>, fd: RawFd, offset: u64, data: &[u8]) -> Self {
        Self {
            ctx,
            fd,
            data: data.to_vec(),
            written: 0,
            file_offset: offset,
            slot: None,
            key: INVALID_KEY,
            submitted: false,
        }
    }
}

impl std::fmt::Debug for FileWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileWrite").field("fd", &self.fd).finish()
    }
}

impl Drop for FileWrite {
    fn drop(&mut self) {
        let mut ctx = self.ctx.lock().expect("op context mutex poisoned");
        if self.key == INVALID_KEY {
            ctx.free_key(self.key);
        } else {
            ctx.orphan(self.key);
        }
    }
}

impl Future for FileWrite {
    type Output = io::Result<()>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let mut ctx = this.ctx.lock().expect("op context mutex poisoned");
        loop {
            if this.written == this.data.len() {
                ctx.free_key(this.key);
                this.key = INVALID_KEY;
                return Poll::Ready(Ok(()));
            }
            if let Some(res) = ctx.take_result(this.key) {
                this.submitted = false;
                match res {
                    Ok(0) => {
                        ctx.free_key(this.key);
                        this.key = INVALID_KEY;
                        return Poll::Ready(Err(io::Error::other("zero-byte file write")));
                    }
                    Ok(n) => {
                        this.written += n as usize;
                        this.file_offset += u64::from(n);
                        continue;
                    }
                    Err(e) => {
                        ctx.free_key(this.key);
                        this.key = INVALID_KEY;
                        return Poll::Ready(Err(e));
                    }
                }
            }
            if this.submitted {
                ctx.register_waker(this.key, cx.waker());
                return Poll::Pending;
            }
            let slot = match this.slot {
                Some(slot) => slot,
                None => {
                    let slot = ctx.buffer_take().expect("registered buffer pool exhausted");
                    this.slot = Some(slot);
                    slot
                }
            };
            if this.key == INVALID_KEY {
                let key = ctx.alloc().expect("in-flight operation table exhausted");
                this.key = key;
            }
            ctx.stage_slot(this.key, slot);
            let remaining = this.data.len() - this.written;
            let chunk = remaining.min(ctx.buffer_size());
            {
                let src = this
                    .data
                    .get(this.written..this.written + chunk)
                    .expect("chunk within data");
                ctx.buffer_mut(slot)
                    .get_mut(..chunk)
                    .expect("chunk within pool buffer")
                    .copy_from_slice(src);
            }
            let token = Token::new(
                engine_core::token::Op::Write,
                slot,
                key_into_u32(this.key),
                0,
            );
            match ctx.submit_write_at(token, this.fd, slot, chunk, this.file_offset) {
                Ok(Some(n)) => {
                    if n == 0 {
                        ctx.free_key(this.key);
                        this.key = INVALID_KEY;
                        return Poll::Ready(Err(io::Error::other("zero-byte file write")));
                    }
                    this.written += n as usize;
                    this.file_offset += u64::from(n);
                }
                Ok(None) => {
                    this.submitted = true;
                    ctx.register_waker(this.key, cx.waker());
                    return Poll::Pending;
                }
                Err(e) => {
                    ctx.free_key(this.key);
                    this.key = INVALID_KEY;
                    return Poll::Ready(Err(e));
                }
            }
        }
    }
}

fn key_into_u32(key: usize) -> u32 {
    u32::try_from(key).expect("slab key within token generation width")
}
