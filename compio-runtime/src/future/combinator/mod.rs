//! Future combinators.

mod buffer_pool;
mod cancel;
mod personality;

pub use buffer_pool::*;
pub use cancel::*;
use compio_driver::{BufferPool, Extra, Key, OpCode};
use futures_util::Stream;
pub use personality::*;

use crate::CancelToken;

scoped_tls::scoped_thread_local!(static CURRENT_EXT: Ext);

/// Data the combinators pass down to the operations polled inside them.
#[derive(Debug, Default, Clone)]
pub(crate) struct Ext {
    personality: Option<u16>,
    cancel: Option<CancelToken>,
    buffer_pool: Option<BufferPool>,
}

impl Ext {
    /// Calls `f` with the data in scope, or the default if none is.
    pub fn with<R>(f: impl FnOnce(&Ext) -> R) -> R {
        if CURRENT_EXT.is_set() {
            CURRENT_EXT.with(f)
        } else {
            f(&Ext::default())
        }
    }

    /// Runs `f` with `self` in scope.
    pub fn scope<R>(&self, f: impl FnOnce() -> R) -> R {
        CURRENT_EXT.set(self, f)
    }

    /// Runs `f` with no data in scope, for code that must not inherit it.
    pub fn isolate<R>(f: impl FnOnce() -> R) -> R {
        if CURRENT_EXT.is_set() {
            CURRENT_EXT.set(&Ext::default(), f)
        } else {
            f()
        }
    }

    pub fn with_personality(&self, personality: u16) -> Self {
        Self {
            personality: Some(personality),
            ..self.clone()
        }
    }

    pub fn with_cancel(&self, token: &CancelToken) -> Self {
        Self {
            cancel: Some(token.clone()),
            ..self.clone()
        }
    }

    pub fn with_buffer_pool(&self, pool: &BufferPool) -> Self {
        Self {
            buffer_pool: Some(pool.clone()),
            ..self.clone()
        }
    }

    pub fn cancel(&self) -> Option<&CancelToken> {
        self.cancel.as_ref()
    }

    pub fn buffer_pool(&self) -> Option<&BufferPool> {
        self.buffer_pool.as_ref()
    }

    pub fn register_cancel<T: OpCode>(&self, key: &Key<T>) {
        if let Some(cancel) = &self.cancel {
            cancel.register(key);
        }
    }

    /// The [`Extra`] to submit with, if it differs from the default.
    pub fn extra(&self, default: impl FnOnce() -> Extra) -> Option<Extra> {
        let personality = self.personality?;
        let mut extra = default();
        extra.set_personality(personality);
        Some(extra)
    }
}

/// Extension trait for futures.
///
/// # Implementation
///
/// The combinators make their data current on this thread while the wrapped
/// future is being polled, and compio operations read it when they are
/// submitted. The data therefore reach every operation polled inside, including
/// those under a sub-executor like `FuturesUnordered`, but not tasks spawned
/// from it, which are polled on their own.
///
/// ```rust,ignore
/// use std::vec::Vec;
///
/// use compio::runtime::{FutureExt, CancelToken};
/// use compio::fs::File;
///
/// let file = File::open("/tmp/file");
/// let cancel = CancelToken::new();
/// file.read(Vec::with_capacity(1024)).with_cancel(cancel.clone()).await;
/// ```
pub trait FutureExt {
    /// Sets the personality for this future.
    ///
    /// This only takes effect on io-uring drivers and will be ignored on other
    /// ones.
    fn with_personality(self, personality: u16) -> WithPersonality<Self>
    where
        Self: Sized,
    {
        WithPersonality::new(self, personality)
    }

    /// Sets the cancel token for this future.
    ///
    /// If multiple [`CancelToken`]s are set, the innermost one (the one being
    /// polled last) will take precedence.
    fn with_cancel(self, token: CancelToken) -> WithCancel<Self>
    where
        Self: Sized,
    {
        WithCancel::new(self, token)
    }

    /// Sets the buffer pool for the managed operations in this future.
    ///
    /// The pool must belong to the runtime, see
    /// [`Runtime::current_buffer_pool`]. If multiple pools are set, the
    /// innermost one takes precedence.
    ///
    /// [`Runtime::current_buffer_pool`]: crate::Runtime::current_buffer_pool
    fn with_buffer_pool(self, pool: BufferPool) -> WithBufferPool<Self>
    where
        Self: Sized,
    {
        WithBufferPool::new(self, pool)
    }
}

impl<F: Future + ?Sized> FutureExt for F {}

/// Extension trait for streams.
///
/// # Implementation
///
/// See [`FutureExt`]. A stream submits operations on each poll, so wrap the
/// whole stream rather than a single `next()`:
///
/// ```rust,ignore
/// use std::vec::Vec;
///
/// use compio::runtime::{StreamExt, CancelToken};
/// use compio::net::TcpStream;
///
/// let input = TcpStream::connect("127.0.0.1:8000").await.unwrap();
/// let cancel = CancelToken::new();
/// let mut input_stream = input.read_multi(0).with_cancel(cancel.clone());
/// while let Some(buf) = input_stream.next().await {
///     let _ = buf.unwrap();
/// }
/// ```
pub trait StreamExt {
    /// Sets the personality for this stream.
    ///
    /// This only takes effect on io-uring drivers and will be ignored on other
    /// ones.
    fn with_personality(self, personality: u16) -> WithPersonality<Self>
    where
        Self: Sized,
    {
        WithPersonality::new(self, personality)
    }

    /// Sets the cancel token for this stream.
    ///
    /// If multiple [`CancelToken`]s are set, the innermost one (the one being
    /// polled last) will take precedence.
    fn with_cancel(self, token: CancelToken) -> WithCancel<Self>
    where
        Self: Sized,
    {
        WithCancel::new(self, token)
    }

    /// Sets the buffer pool for the managed operations in this stream.
    ///
    /// See [`FutureExt::with_buffer_pool`].
    fn with_buffer_pool(self, pool: BufferPool) -> WithBufferPool<Self>
    where
        Self: Sized,
    {
        WithBufferPool::new(self, pool)
    }
}

impl<F: Stream + ?Sized> StreamExt for F {}
