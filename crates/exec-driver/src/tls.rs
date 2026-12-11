//! Async TLS over established sockets: drives [`exec_tls`]'s step API with
//! in-flight [`ReadOwned`]/[`WriteAll`] operations.
//!
//! The bridge: `exec_tls` speaks a synchronous non-blocking [`Duplex`],
//! an executor speaks futures. [`DuplexOps`] adapts one to the other by
//! storing the in-flight op inside the future that owns the poll loop:
//! `WouldBlock` means "op still pending, poll me again".

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use exec_tls::rustls::pki_types::ServerName;
use exec_tls::rustls::{ClientConfig, ServerConfig};
use exec_tls::{Duplex, TlsStream};

use crate::{Connected, ReadOwned, WriteAll};

/// One-chunk duplex view over a connected socket, backed by in-flight ops.
struct DuplexOps<'a> {
    conn: &'a Connected,
    read_op: &'a mut Option<ReadOwned>,
    write_op: &'a mut Option<WriteAll>,
    waker: &'a Waker,
}

fn would_block() -> io::Error {
    io::ErrorKind::WouldBlock.into()
}

impl Duplex for DuplexOps<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.read_op.is_none() {
            *self.read_op = Some(self.conn.read_owned(vec![0u8; 4096]));
        }
        let op = match self.read_op.as_mut() {
            Some(op) => op,
            None => return Err(would_block()),
        };
        let mut cx = Context::from_waker(self.waker);
        match Pin::new(op).poll(&mut cx) {
            Poll::Pending => Err(would_block()),
            Poll::Ready((res, data)) => {
                *self.read_op = None;
                let n = res?;
                let n = n.min(buf.len());
                let src = data.get(..n).unwrap_or_default();
                let dst = buf
                    .get_mut(..n)
                    .ok_or_else(|| io::Error::other("duplex read buffer too small"))?;
                dst.copy_from_slice(src);
                Ok(n)
            }
        }
    }

    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.write_op.is_none() {
            *self.write_op = Some(self.conn.write_all(buf));
        }
        let op = match self.write_op.as_mut() {
            Some(op) => op,
            None => return Err(would_block()),
        };
        let mut cx = Context::from_waker(self.waker);
        match Pin::new(op).poll(&mut cx) {
            Poll::Pending => Err(would_block()),
            Poll::Ready(res) => {
                *self.write_op = None;
                res?;
                Ok(buf.len())
            }
        }
    }
}

/// Future for the TLS handshake on an established socket.
pub struct TlsHandshake {
    conn: Option<Connected>,
    tls: Option<TlsStream>,
    read_op: Option<ReadOwned>,
    write_op: Option<WriteAll>,
    waker: Option<Waker>,
}

impl std::fmt::Debug for TlsHandshake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsHandshake").finish_non_exhaustive()
    }
}

impl TlsHandshake {
    /// Client handshake over `conn`.
    ///
    /// # Errors
    /// rustls rejects the configuration/name.
    pub fn client(
        conn: Connected,
        config: Arc<ClientConfig>,
        server_name: ServerName<'static>,
    ) -> io::Result<Self> {
        Ok(Self {
            conn: Some(conn),
            tls: Some(TlsStream::client(config, server_name)?),
            read_op: None,
            write_op: None,
            waker: None,
        })
    }

    /// Server handshake over `conn`.
    ///
    /// # Errors
    /// rustls rejects the configuration.
    pub fn server(conn: Connected, config: Arc<ServerConfig>) -> io::Result<Self> {
        Ok(Self {
            conn: Some(conn),
            tls: Some(TlsStream::server(config)?),
            read_op: None,
            write_op: None,
            waker: None,
        })
    }
}

impl Future for TlsHandshake {
    type Output = io::Result<TlsConnected>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        this.waker = Some(cx.waker().clone());
        let waker = match this.waker.clone() {
            Some(w) => w,
            None => return Poll::Pending,
        };
        let conn = match this.conn.as_ref() {
            Some(c) => c,
            None => return Poll::Pending,
        };
        let tls = match this.tls.as_mut() {
            Some(t) => t,
            None => return Poll::Pending,
        };
        let outcome = {
            let mut ops = DuplexOps {
                conn,
                read_op: &mut this.read_op,
                write_op: &mut this.write_op,
                waker: &waker,
            };
            tls.handshake_step(&mut ops)
        };
        match outcome {
            Ok(true) => {
                let conn = this
                    .conn
                    .take()
                    .expect("conn present until handshake completes");
                let tls = this
                    .tls
                    .take()
                    .expect("tls present until handshake completes");
                Poll::Ready(Ok(TlsConnected { conn, tls }))
            }
            Ok(false) => Poll::Pending,
            Err(e) => Poll::Ready(Err(e)),
        }
    }
}

/// An established TLS session over a socket. All IO methods take
/// `&mut self` (the TLS state machine is stateful).
pub struct TlsConnected {
    conn: Connected,
    tls: TlsStream,
}

impl std::fmt::Debug for TlsConnected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsConnected").finish_non_exhaustive()
    }
}

impl TlsConnected {
    /// Encrypts and delivers `data` fully.
    pub fn write_all(&mut self, data: &[u8]) -> TlsWrite<'_> {
        TlsWrite {
            owner: self,
            data: data.to_vec(),
            written: 0,
            read_op: None,
            write_op: None,
            waker: None,
        }
    }

    /// Decrypts up to `buf.len()` bytes. `Ok(0)` is an orderly EOF.
    pub fn read<'a>(&'a mut self, buf: &'a mut [u8]) -> TlsRead<'a> {
        TlsRead {
            owner: self,
            buf,
            read_op: None,
            write_op: None,
            waker: None,
        }
    }

    /// Sends close_notify and flushes it.
    pub fn close(self) -> TlsClose {
        TlsClose {
            owner: self,
            read_op: None,
            write_op: None,
            waker: None,
        }
    }

    /// The plaintext fd (diagnostics).
    #[must_use]
    pub fn fd(&self) -> std::os::fd::RawFd {
        self.conn.fd()
    }
}

/// Future for [`TlsConnected::write_all`].
pub struct TlsWrite<'a> {
    owner: &'a mut TlsConnected,
    data: Vec<u8>,
    written: usize,
    read_op: Option<ReadOwned>,
    write_op: Option<WriteAll>,
    waker: Option<Waker>,
}

impl Future for TlsWrite<'_> {
    type Output = io::Result<()>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        this.waker = Some(cx.waker().clone());
        let waker = match this.waker.clone() {
            Some(w) => w,
            None => return Poll::Pending,
        };
        let owner = &mut *this.owner;
        let mut ops = DuplexOps {
            conn: &owner.conn,
            read_op: &mut this.read_op,
            write_op: &mut this.write_op,
            waker: &waker,
        };
        let mut cx2 = Context::from_waker(&waker);
        let _ = &mut cx2;
        loop {
            if this.written == this.data.len() {
                if let Err(e) = owner.tls.flush(&mut ops) {
                    return Poll::Ready(Err(e));
                }
                if owner.tls.has_pending() {
                    return Poll::Pending;
                }
                return Poll::Ready(Ok(()));
            }
            let remaining = this.data.get(this.written..).unwrap_or_default();
            match owner.tls.write(&mut ops, remaining) {
                Ok(n) => this.written += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Poll::Pending,
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }
}

/// Future for [`TlsConnected::read`].
pub struct TlsRead<'a> {
    owner: &'a mut TlsConnected,
    buf: &'a mut [u8],
    read_op: Option<ReadOwned>,
    write_op: Option<WriteAll>,
    waker: Option<Waker>,
}

impl Future for TlsRead<'_> {
    type Output = io::Result<usize>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        this.waker = Some(cx.waker().clone());
        let waker = match this.waker.clone() {
            Some(w) => w,
            None => return Poll::Pending,
        };
        let owner = &mut *this.owner;
        let mut ops = DuplexOps {
            conn: &owner.conn,
            read_op: &mut this.read_op,
            write_op: &mut this.write_op,
            waker: &waker,
        };
        match owner.tls.read(&mut ops, this.buf) {
            Ok(n) => Poll::Ready(Ok(n)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Poll::Pending,
            Err(e) => Poll::Ready(Err(e)),
        }
    }
}

/// Future for [`TlsConnected::close`].
pub struct TlsClose {
    owner: TlsConnected,
    read_op: Option<ReadOwned>,
    write_op: Option<WriteAll>,
    waker: Option<Waker>,
}

impl Future for TlsClose {
    type Output = io::Result<()>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        this.waker = Some(cx.waker().clone());
        let waker = match this.waker.clone() {
            Some(w) => w,
            None => return Poll::Pending,
        };
        let owner = &mut this.owner;
        let mut ops = DuplexOps {
            conn: &owner.conn,
            read_op: &mut this.read_op,
            write_op: &mut this.write_op,
            waker: &waker,
        };
        if let Err(e) = owner.tls.close_notify(&mut ops) {
            return Poll::Ready(Err(e));
        }
        if owner.tls.has_pending() {
            return Poll::Pending;
        }
        Poll::Ready(Ok(()))
    }
}
