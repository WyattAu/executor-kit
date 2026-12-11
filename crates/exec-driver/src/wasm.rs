//! wasm driver surface: WASI file IO adapted to futures.
//!
//! Browser wasm has no file descriptors; WASI preview1 has fds but no
//! `connect`/`bind`. So this lane is file IO only: WASI file calls are
//! synchronous under the hood, so each future completes on its first
//! poll (no parking, no threads). Everything else on wasm comes from
//! exec-core (scheduler), http-kit / sql-kit (protocols) and exec-tls
//! (TLS with a pure-Rust provider).
//!
//! Positional IO uses the stable `Seek` + `Read`/`Write` pair (the
//! `FileExt` traits are still unstable for WASI); wasm is
//! single-threaded, so a `RefCell` is enough to keep the `&self` API.

#[cfg(target_os = "wasi")]
mod wasi {
    use std::cell::RefCell;
    use std::future::{ready, Ready};
    use std::io::{self, Read, Seek, SeekFrom, Write};

    /// A file on WASI with positional read/write.
    #[derive(Debug)]
    pub struct WasiFile {
        file: RefCell<std::fs::File>,
    }

    impl WasiFile {
        /// Opens `path` for reading.
        ///
        /// # Errors
        /// Standard open errors.
        pub fn open(path: &std::path::Path) -> io::Result<Self> {
            Ok(Self {
                file: RefCell::new(std::fs::File::open(path)?),
            })
        }

        /// Creates or truncates `path` for writing.
        ///
        /// # Errors
        /// Standard open errors.
        pub fn create(path: &std::path::Path) -> io::Result<Self> {
            Ok(Self {
                file: RefCell::new(
                    std::fs::OpenOptions::new()
                        .create(true)
                        .truncate(true)
                        .read(true)
                        .write(true)
                        .open(path)?,
                ),
            })
        }

        /// Reads up to `buf.len()` bytes at `offset`; the buffer comes
        /// back with the result. Completes on first poll.
        #[must_use]
        pub fn read_at(
            &self,
            offset: u64,
            mut buf: Vec<u8>,
        ) -> Ready<(io::Result<usize>, Vec<u8>)> {
            let res = (|| {
                let mut file = self.file.borrow_mut();
                file.seek(SeekFrom::Start(offset))?;
                file.read(&mut buf)
            })();
            ready((res, buf))
        }

        /// Writes all of `data` at `offset`. Completes on first poll.
        #[must_use]
        pub fn write_at(&self, offset: u64, data: &[u8]) -> Ready<io::Result<()>> {
            let res = (|| {
                let mut file = self.file.borrow_mut();
                file.seek(SeekFrom::Start(offset))?;
                file.write_all(data)
            })();
            ready(res)
        }
    }
}

#[cfg(target_os = "wasi")]
pub use wasi::WasiFile;
