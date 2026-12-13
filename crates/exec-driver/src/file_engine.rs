//! Portable file engine: the [`Engine`] contract over `std::fs`
//! positional IO.
//!
//! Handles are table indices (not OS descriptors): the engine owns the
//! opened files. That makes it run natively (and be tested there), on
//! WASI, and compile on browser wasm (where `std::fs` fails at runtime
//! instead of compiling out).
//!
//! Socket operations are `Unsupported`: this engine exists for the file
//! lane, which is what WASI p1 actually provides.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

use engine_core::buffer::BufferPool;
use engine_core::engine::{Cqe, Engine, Poll};
use engine_core::token::Token;
use engine_core::RawFd;

fn unsupported(what: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        format!("{what} unsupported by the file engine"),
    )
}

#[derive(Default)]
struct FileTable {
    files: HashMap<RawFd, File>,
    next: RawFd,
}

/// [`Engine`] serving `read_at`/`write_at`/`close` over opened files with
/// a registered-buffer pool.
pub struct FileEngine {
    pool: BufferPool,
    inner: Mutex<FileTable>,
}

impl FileEngine {
    /// Creates the engine over `pool` (slots are the IO buffers).
    #[must_use]
    pub fn new(pool: BufferPool) -> Self {
        Self {
            pool,
            inner: Mutex::new(FileTable {
                files: HashMap::new(),
                next: 3, // 0..=2 stay meaningful as stdio-style handles
            }),
        }
    }

    /// Opens (or creates) `path` for read+write and returns its handle.
    ///
    /// # Errors
    /// Standard open errors.
    pub fn open(&self, path: &Path) -> std::io::Result<RawFd> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        let mut table = self.inner.lock().expect("file table mutex poisoned");
        let fd = table.next;
        table.next += 1;
        table.files.insert(fd, file);
        Ok(fd)
    }

    /// The buffer pool (callers stage/read slot data through it).
    pub fn pool_mut(&mut self) -> &mut BufferPool {
        &mut self.pool
    }

    /// The buffer pool.
    #[must_use]
    pub fn pool(&self) -> &BufferPool {
        &self.pool
    }
}

impl Engine for FileEngine {
    fn kind(&self) -> &'static str {
        "std-file"
    }

    fn add_listener(&mut self, _fd: RawFd, _token: Token) -> std::io::Result<()> {
        Err(unsupported("listeners"))
    }

    fn add_stream(&mut self, _fd: RawFd, _token: Token) -> std::io::Result<()> {
        Err(unsupported("streams"))
    }

    fn register_conn(&mut self, _slot: u32, _fd: RawFd) -> std::io::Result<()> {
        Err(unsupported("registered files"))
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

    fn read(&mut self, _token: Token, _fd: RawFd, _slot: u32) -> std::io::Result<Poll> {
        Err(unsupported("socket reads"))
    }

    fn write(
        &mut self,
        _token: Token,
        _fd: RawFd,
        _slot: u32,
        _len: usize,
        _offset: usize,
    ) -> std::io::Result<Poll> {
        Err(unsupported("socket writes"))
    }

    fn close(&mut self, _token: Token, fd: RawFd) -> std::io::Result<Poll> {
        let mut table = self.inner.lock().expect("file table mutex poisoned");
        match table.files.remove(&fd) {
            Some(file) => {
                drop(file); // closes the descriptor
                Ok(Poll::Done(0))
            }
            None => Err(std::io::Error::other("unknown file handle")),
        }
    }

    fn connect(
        &mut self,
        _token: Token,
        _addr: std::net::SocketAddr,
    ) -> std::io::Result<(RawFd, Poll)> {
        Err(unsupported("connects"))
    }

    fn read_at(
        &mut self,
        _token: Token,
        fd: RawFd,
        slot: u32,
        file_offset: u64,
    ) -> std::io::Result<Poll> {
        let mut table = self.inner.lock().expect("file table mutex poisoned");
        let file = table
            .files
            .get_mut(&fd)
            .ok_or_else(|| std::io::Error::other("unknown file handle"))?;
        file.seek(SeekFrom::Start(file_offset))?;
        let buf = self.pool.slot_mut(slot);
        let n = file.read(buf)?;
        u32::try_from(n)
            .map(Poll::Done)
            .map_err(|_| std::io::Error::other("read count overflows u32"))
    }

    fn write_at(
        &mut self,
        _token: Token,
        fd: RawFd,
        slot: u32,
        len: usize,
        file_offset: u64,
    ) -> std::io::Result<Poll> {
        let mut table = self.inner.lock().expect("file table mutex poisoned");
        let file = table
            .files
            .get_mut(&fd)
            .ok_or_else(|| std::io::Error::other("unknown file handle"))?;
        file.seek(SeekFrom::Start(file_offset))?;
        let data = self.pool.slot(slot).get(..len).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "len beyond the slot")
        })?;
        file.write_all(data)?;
        Ok(Poll::Done(len as u32))
    }

    fn read_vectored(
        &mut self,
        _token: Token,
        _fd: RawFd,
        _iovs: Box<[engine_core::IoVec]>,
    ) -> std::io::Result<Poll> {
        Err(unsupported("vectored reads"))
    }

    fn write_vectored(
        &mut self,
        _token: Token,
        _fd: RawFd,
        _iovs: Box<[engine_core::IoVec]>,
    ) -> std::io::Result<Poll> {
        Err(unsupported("vectored writes"))
    }

    fn connect_unix(&mut self, _token: Token, _path: &Path) -> std::io::Result<(RawFd, Poll)> {
        Err(unsupported("unix connects"))
    }

    fn accept(
        &mut self,
        _lfd: RawFd,
        _ltoken: Token,
    ) -> std::io::Result<Option<(RawFd, std::net::SocketAddr)>> {
        Err(unsupported("accepts"))
    }

    fn splice_pump(
        &mut self,
        _a: Token,
        _afd: RawFd,
        _b: Token,
        _bfd: RawFd,
    ) -> std::io::Result<()> {
        Err(unsupported("splice"))
    }

    fn remove(&mut self, fd: RawFd) {
        let mut table = self.inner.lock().expect("file table mutex poisoned");
        let _ = table.files.remove(&fd);
    }

    fn poll(
        &mut self,
        _timeout: Option<std::time::Duration>,
        _out: &mut Vec<Cqe>,
    ) -> std::io::Result<()> {
        Ok(()) // everything completes inline
    }

    fn take_accepted(&mut self, _fd: RawFd) -> Option<std::net::SocketAddr> {
        None
    }
}

impl exec_ops::OpContext for FileEngine {
    fn alloc(&mut self) -> Option<usize> {
        Some(0) // inline ops: the key is bookkeeping only
    }
    fn free_key(&mut self, _key: usize) {}
    fn register_waker(&mut self, _key: usize, _waker: &std::task::Waker) {}
    fn take_result(&mut self, _key: usize) -> Option<std::io::Result<u32>> {
        None // completions are inline
    }
    fn buffer_take(&mut self) -> Option<u32> {
        self.pool.take()
    }
    fn buffer_release(&mut self, slot: u32) {
        self.pool.release(slot);
    }
    fn buffer_size(&self) -> usize {
        self.pool.buf_size()
    }
    fn buffer(&self, slot: u32) -> &[u8] {
        self.pool.slot(slot)
    }
    fn buffer_mut(&mut self, slot: u32) -> &mut [u8] {
        self.pool.slot_mut(slot)
    }
    fn stage_slot(&mut self, _key: usize, _slot: u32) {}
    fn orphan(&mut self, _key: usize) {}
    fn submit_read_at(
        &mut self,
        token: Token,
        fd: RawFd,
        slot: u32,
        offset: u64,
    ) -> std::io::Result<Option<u32>> {
        match self.read_at(token, fd, slot, offset)? {
            Poll::Done(n) => Ok(Some(n)),
            Poll::Pending => Ok(None),
        }
    }
    fn submit_write_at(
        &mut self,
        token: Token,
        fd: RawFd,
        slot: u32,
        len: usize,
        offset: u64,
    ) -> std::io::Result<Option<u32>> {
        match self.write_at(token, fd, slot, len, offset)? {
            Poll::Done(n) => Ok(Some(n)),
            Poll::Pending => Ok(None),
        }
    }
}
