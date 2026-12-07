use std::{
    borrow::Borrow,
    cell::RefCell,
    io,
    pin::Pin,
    task::{Context, Poll},
};

use compio_driver::{BufferPool, BufferPoolConfig, BufferPoolHandle, Proactor};
use futures_util::{Stream, stream::FusedStream};
use pin_project_lite::pin_project;

mod forward;

scoped_tls::scoped_thread_local!(pub(crate) static CURRENT_BUFFER_POOL: BufferPool);

/// A borrowed view of the pools owned by a runtime.
pub struct BufferGroup<'a> {
    pub(crate) driver: &'a RefCell<Proactor>,
}

impl BufferGroup<'_> {
    /// Claim a pool whose registration is retired when its handle is dropped.
    pub fn claim(&self, config: impl Borrow<BufferPoolConfig>) -> io::Result<BufferPoolHandle> {
        self.driver.borrow_mut().buffer_group().claim(config)
    }

    /// Retire a pool, rejecting new operations and reclaiming it once drained.
    ///
    /// See [`compio_driver::BufferGroup::evict`] for retry semantics.
    pub fn evict(&self, pool: &BufferPoolHandle) -> io::Result<()> {
        self.driver.borrow_mut().buffer_group().evict(pool)
    }
}

pin_project! {
    /// An I/O object, future or stream bound to a buffer pool.
    ///
    /// Moving a [`BufferPoolHandle`] into this wrapper transfers its retirement
    /// responsibility. Borrow it to share a scoped pool, or pass an
    /// `Rc<BufferPoolHandle>` to share its lifetime across local tasks.
    /// The original runtime must be current when performing managed I/O.
    pub struct WithBufferPool<T, P = BufferPoolHandle> {
        // Cancel the inner operation before retiring its pool registration.
        #[pin]
        inner: T,
        pool: P,
    }
}

impl<T, P: Borrow<BufferPoolHandle>> WithBufferPool<T, P> {
    /// Bind a pool to an I/O object, future or stream.
    pub fn new(inner: T, pool: P) -> Self {
        Self { inner, pool }
    }

    /// Access the original object explicitly, without applying the binding.
    pub fn get_ref(&self) -> &T {
        &self.inner
    }

    /// Mutably access the original object without applying the binding.
    pub fn get_mut(&mut self) -> &mut T {
        &mut self.inner
    }

    /// Borrow the registration handle without transferring ownership.
    pub fn pool(&self) -> &BufferPoolHandle {
        self.pool.borrow()
    }

    /// Return the object and pool binding together, preserving ownership.
    pub fn unbind(self) -> (T, P) {
        (self.inner, self.pool)
    }

    /// Borrow both the object and its registration for a forwarded operation.
    pub fn as_ref(&self) -> WithBufferPool<&T, &BufferPoolHandle> {
        WithBufferPool::new(&self.inner, self.pool())
    }

    /// Mutably borrow the object and borrow its registration.
    pub fn as_mut(&mut self) -> WithBufferPool<&mut T, &BufferPoolHandle> {
        WithBufferPool::new(&mut self.inner, self.pool.borrow())
    }

    /// Transform the object while preserving the pool binding.
    ///
    /// The pool also applies while constructing the result. For example,
    /// `socket.map(UdpSocket::close).await` keeps the registration until close
    /// finishes or is cancelled.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> WithBufferPool<U, P> {
        let (inner, pool) = self.unbind();
        let inner = CURRENT_BUFFER_POOL.set(pool.borrow().as_pool(), || f(inner));
        WithBufferPool::new(inner, pool)
    }
}

impl<T, P: Borrow<BufferPoolHandle>> AsRef<BufferPoolHandle> for WithBufferPool<T, P> {
    fn as_ref(&self) -> &BufferPoolHandle {
        self.pool()
    }
}

/// Bind an owned, borrowed, or shared pool registration to an object.
pub trait BufferPoolExt: Sized {
    /// Attach a pool to an I/O object, future or stream.
    fn with_buffer_pool<P: Borrow<BufferPoolHandle>>(self, pool: P) -> WithBufferPool<Self, P> {
        WithBufferPool::new(self, pool)
    }
}

impl<T> BufferPoolExt for T {}

impl<F: Future, P: Borrow<BufferPoolHandle>> Future for WithBufferPool<F, P> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        CURRENT_BUFFER_POOL.set(P::borrow(this.pool).as_pool(), || this.inner.poll(cx))
    }
}

impl<S: Stream, P: Borrow<BufferPoolHandle>> Stream for WithBufferPool<S, P> {
    type Item = S::Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.project();
        CURRENT_BUFFER_POOL.set(P::borrow(this.pool).as_pool(), || this.inner.poll_next(cx))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl<S: FusedStream, P: Borrow<BufferPoolHandle>> FusedStream for WithBufferPool<S, P> {
    fn is_terminated(&self) -> bool {
        self.inner.is_terminated()
    }
}
