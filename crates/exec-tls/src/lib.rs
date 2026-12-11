//! # exec-tls
//!
//! Step-driven TLS layer for `exec-core`: rustls state machines over a
//! non-blocking [`Duplex`], executor-agnostic by construction.
//!
//! The executor integration is a mapping, not a rewrite: an async task
//! polls [`TlsStream::handshake_step`] / [`TlsStream::read`] /
//! [`TlsStream::write`] and, on `WouldBlock`, registers a waker on the
//! socket and retries after the next poll. Nothing in this crate knows
//! about io_uring, tokio, or exec-core's task model.
//!
//! ```no_run
//! use std::sync::Arc;
//! use exec_tls::TlsStream;
//!
//! // config: rustls ClientConfig / ServerConfig built by the caller
//! # fn demo(config: Arc<rustls::ClientConfig>) -> std::io::Result<()> {
//! let mut tls = TlsStream::client(config, "example.com".try_into().expect("name"))?;
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

/// Installs the pure-Rust provider (`rustls-pure`, TLS 1.3) as the
/// process default. Call once before creating TLS streams on wasm.
///
/// # Errors
/// Returns the already-installed provider if one exists.
#[cfg(all(feature = "wasm-provider", target_family = "wasm"))]
pub fn install_wasm_provider() -> Result<(), std::sync::Arc<rustls::crypto::CryptoProvider>> {
    rustls::crypto::CryptoProvider::install_default(rustls_pure::provider())
}

use std::io;
use std::sync::Arc;

pub use rustls;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, ServerConfig, ServerConnection};

/// Non-blocking byte duplex. `read`/`write` may return
/// [`io::ErrorKind::WouldBlock`] (caller retries after the next poll);
/// `read` returning `0` means the peer closed.
pub trait Duplex {
    /// Reads up to `buf.len()` bytes.
    ///
    /// # Errors
    /// [`io::ErrorKind::WouldBlock`] when no bytes are ready yet, or a
    /// transport failure.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    /// Writes some bytes, returning how many were accepted.
    ///
    /// # Errors
    /// [`io::ErrorKind::WouldBlock`] when the peer buffer is full, or a
    /// transport failure.
    fn write(&mut self, buf: &[u8]) -> io::Result<usize>;
}

enum Side {
    Client(ClientConnection),
    Server(ServerConnection),
}

/// One end of a TLS session (client or server), driven step by step over
/// a [`Duplex`].
pub struct TlsStream {
    side: Side,
    /// TLS records produced but not yet fully written to the duplex.
    pending: Vec<u8>,
    /// Encrypted bytes received but not yet consumed by rustls (a socket
    /// read can carry more than one record, or a partial one).
    inbound: Vec<u8>,
    /// Plaintext EOF observed (peer close_notify or transport EOF).
    eof: bool,
}

impl std::fmt::Debug for TlsStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsStream")
            .field(
                "side",
                &match self.side {
                    Side::Client(_) => "client",
                    Side::Server(_) => "server",
                },
            )
            .field("handshaking", &self.is_handshaking())
            .finish()
    }
}

impl TlsStream {
    /// Client end of a session.
    ///
    /// # Errors
    /// rustls rejects the configuration/name combination.
    pub fn client(config: Arc<ClientConfig>, server_name: ServerName<'static>) -> io::Result<Self> {
        let conn = ClientConnection::new(config, server_name).map_err(io::Error::other)?;
        Ok(Self {
            side: Side::Client(conn),
            pending: Vec::new(),
            inbound: Vec::new(),
            eof: false,
        })
    }

    /// Server end of a session.
    ///
    /// # Errors
    /// rustls rejects the configuration.
    pub fn server(config: Arc<ServerConfig>) -> io::Result<Self> {
        let conn = ServerConnection::new(config).map_err(io::Error::other)?;
        Ok(Self {
            side: Side::Server(conn),
            pending: Vec::new(),
            inbound: Vec::new(),
            eof: false,
        })
    }

    /// True until the handshake completes.
    #[must_use]
    pub fn is_handshaking(&self) -> bool {
        match &self.side {
            Side::Client(c) => c.is_handshaking(),
            Side::Server(c) => c.is_handshaking(),
        }
    }

    /// True when TLS records are buffered but not yet written out.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// True when the TLS layer wants encrypted bytes from the peer.
    #[must_use]
    pub fn wants_read(&self) -> bool {
        match &self.side {
            Side::Client(c) => c.wants_read(),
            Side::Server(c) => c.wants_read(),
        }
    }

    /// Drives the handshake as far as `io` allows.
    ///
    /// Returns `Ok(true)` once the handshake is complete, `Ok(false)`
    /// when more peer bytes or duplex capacity are needed, and an error
    /// on transport/protocol failure.
    ///
    /// # Errors
    /// Transport failure, peer EOF during the handshake, or a rustls
    /// protocol error.
    pub fn handshake_step(&mut self, io: &mut impl Duplex) -> io::Result<bool> {
        self.flush(io)?;
        if self.is_handshaking() && self.wants_read() {
            let mut buf = [0u8; 4096];
            match io.read(&mut buf) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "peer closed during handshake",
                    ));
                }
                Ok(n) => {
                    let data = buf.get(..n).unwrap_or_default();
                    self.feed(data)?;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        }
        self.flush(io)?;
        // Complete only when the handshake is done AND every produced
        // record has reached the duplex: resolving with pending output
        // hands the peer an in-flight write the next owner would repeat.
        Ok(!self.is_handshaking() && !self.has_pending())
    }

    /// Reads plaintext. `Ok(0)` is a clean EOF (close_notify or transport
    /// close); `WouldBlock` means retry after the next poll.
    ///
    /// # Errors
    /// [`io::ErrorKind::WouldBlock`], transport failure, or a rustls
    /// protocol error.
    pub fn read(&mut self, io: &mut impl Duplex, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.eof {
                return Ok(0);
            }
            match match &mut self.side {
                Side::Client(c) => io::Read::read(&mut c.reader(), buf),
                Side::Server(c) => io::Read::read(&mut c.reader(), buf),
            } {
                Ok(0) => {}
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
            if !self.wants_read() {
                // Close_notify processed: no more plaintext will come.
                self.eof = true;
                return Ok(0);
            }
            let mut tmp = [0u8; 4096];
            match io.read(&mut tmp) {
                Ok(0) => {
                    self.eof = true;
                    return Ok(0);
                }
                Ok(n) => {
                    let data = tmp.get(..n).unwrap_or_default();
                    self.feed(data)?;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    return Err(io::Error::from(io::ErrorKind::WouldBlock));
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Writes plaintext: encrypts into the TLS layer and flushes as much
    /// as the duplex accepts. Returns the plaintext bytes consumed
    /// (always `data.len()` on success).
    ///
    /// # Errors
    /// Transport failure or a rustls error. A fully buffered write whose
    /// flush hit `WouldBlock` is still `Ok`; call [`TlsStream::flush`]
    /// before dropping to confirm delivery.
    pub fn write(&mut self, io: &mut impl Duplex, data: &[u8]) -> io::Result<usize> {
        let n = match &mut self.side {
            Side::Client(c) => io::Write::write(&mut c.writer(), data)?,
            Side::Server(c) => io::Write::write(&mut c.writer(), data)?,
        };
        self.flush(io)?;
        Ok(n)
    }

    /// Pushes pending TLS records to `io` (retry on `WouldBlock`).
    ///
    /// # Errors
    /// Transport failure.
    pub fn flush(&mut self, io: &mut impl Duplex) -> io::Result<()> {
        loop {
            if self.pending.is_empty() {
                let wants_write = match &self.side {
                    Side::Client(c) => c.wants_write(),
                    Side::Server(c) => c.wants_write(),
                };
                if !wants_write {
                    return Ok(());
                }
                let mut out = Vec::new();
                match &mut self.side {
                    Side::Client(c) => {
                        let _ = c.write_tls(&mut out)?;
                    }
                    Side::Server(c) => {
                        let _ = c.write_tls(&mut out)?;
                    }
                }
                self.pending = out;
            }
            match io.write(&self.pending) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    self.pending.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }

    /// Queues a close_notify alert and flushes what fits.
    ///
    /// # Errors
    /// Transport failure.
    pub fn close_notify(&mut self, io: &mut impl Duplex) -> io::Result<()> {
        match &mut self.side {
            Side::Client(c) => c.send_close_notify(),
            Side::Server(c) => c.send_close_notify(),
        }
        self.flush(io)
    }

    fn feed(&mut self, data: &[u8]) -> io::Result<()> {
        self.inbound.extend_from_slice(data);
        // Never call read_tls with an empty reader: rustls treats Ok(0)
        // as transport EOF, which would poison the connection.
        while !self.inbound.is_empty() {
            // read_tls consumes only what it needs for its records; the
            // rest stays buffered for the next call (dropping it corrupts
            // the stream whenever one socket read carries several
            // records or splits one).
            let mut cursor = std::io::Cursor::new(self.inbound.as_slice());
            let res = match &mut self.side {
                Side::Client(c) => c.read_tls(&mut cursor),
                Side::Server(c) => c.read_tls(&mut cursor),
            };
            let n = res?;
            self.inbound.drain(..n.min(self.inbound.len()));
            if n == 0 {
                return Ok(());
            }
            let _state = match &mut self.side {
                Side::Client(c) => c
                    .process_new_packets()
                    .map_err(|e| io::Error::other(format!("{e}")))?,
                Side::Server(c) => c
                    .process_new_packets()
                    .map_err(|e| io::Error::other(format!("{e}")))?,
            };
        }
        Ok(())
    }
}
