use std::{
    pin::Pin,
    task::{Context, Poll},
};

use compio_driver::BufferPool;
use futures_util::Stream;
use pin_project_lite::pin_project;

use crate::future::Ext;

pin_project! {
    /// A future or stream with a buffer pool attached to it.
    ///
    /// Created with [`FutureExt::with_buffer_pool`] or
    /// [`StreamExt::with_buffer_pool`].
    ///
    /// [`FutureExt::with_buffer_pool`]: crate::FutureExt::with_buffer_pool
    /// [`StreamExt::with_buffer_pool`]: crate::StreamExt::with_buffer_pool
    pub struct WithBufferPool<F: ?Sized> {
        pool: BufferPool,
        #[pin]
        future: F,
    }
}

impl<F> WithBufferPool<F> {
    /// Create a new [`WithBufferPool`].
    pub fn new(future: F, pool: BufferPool) -> Self {
        Self { future, pool }
    }
}

impl<F: Future + ?Sized> Future for WithBufferPool<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let ext = Ext::with(|ext| ext.with_buffer_pool(this.pool));
        ext.scope(|| this.future.poll(cx))
    }
}

impl<F: Stream + ?Sized> Stream for WithBufferPool<F> {
    type Item = F::Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.project();
        let ext = Ext::with(|ext| ext.with_buffer_pool(this.pool));
        ext.scope(|| this.future.poll_next(cx))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.future.size_hint()
    }
}
