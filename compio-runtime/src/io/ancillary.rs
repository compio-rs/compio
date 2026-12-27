//! Runtime-specific ancillary (control message) I/O traits.

#[cfg(feature = "allocator_api")]
use std::alloc::Allocator;
use std::io;

use compio_buf::{BufResult, IoBuf, IoBufMut, IoVectoredBuf, t_alloc};
use compio_driver::{BufferRef, op::ReturnFlags};
use futures_util::Stream;

use super::AsyncReadManaged;

/// Trait for zerocopy asynchronous write with ancillary (control) data.
/// Intended for connected stream sockets (TCP, Unix streams) where no
/// destination address is needed.
pub trait AsyncWriteAncillaryZerocopy {
    /// The future that will be resolved when the buffer is safe to be reused.
    type BufferReadyFuture<T: IoBuf, C: IoBuf>: Future<Output = (T, C)>;
    /// The future that will be resolved when the vectored buffer is safe to be
    /// reused.
    type VectoredBufferReadyFuture<T: IoVectoredBuf, C: IoBuf>: Future<Output = (T, C)>;

    /// Write some bytes from buffer into this source using the underlying
    /// zero-copy mechanism. It returns a result of the underlying write
    /// operation and a future that will be resolved when the buffer is safe
    /// to be reused.
    fn write_zerocopy_with_ancillary<T: IoBuf, C: IoBuf>(
        &mut self,
        buf: T,
        control: C,
    ) -> impl Future<Output = BufResult<usize, Self::BufferReadyFuture<T, C>>>;

    /// Like `write_zerocopy_with_ancillary`, except that it writes from a
    /// buffer implementing [`IoVectoredBuf`] into the source.
    fn write_zerocopy_vectored_with_ancillary<T: IoVectoredBuf, C: IoBuf>(
        &mut self,
        buf: T,
        control: C,
    ) -> impl Future<Output = BufResult<usize, Self::VectoredBufferReadyFuture<T, C>>>;
}

impl<A: AsyncWriteAncillaryZerocopy + ?Sized> AsyncWriteAncillaryZerocopy for &mut A {
    type BufferReadyFuture<T: IoBuf, C: IoBuf> = A::BufferReadyFuture<T, C>;
    type VectoredBufferReadyFuture<T: IoVectoredBuf, C: IoBuf> = A::VectoredBufferReadyFuture<T, C>;

    #[inline]
    fn write_zerocopy_with_ancillary<T: IoBuf, C: IoBuf>(
        &mut self,
        buf: T,
        control: C,
    ) -> impl Future<Output = BufResult<usize, Self::BufferReadyFuture<T, C>>> {
        (**self).write_zerocopy_with_ancillary(buf, control)
    }

    #[inline]
    fn write_zerocopy_vectored_with_ancillary<T: IoVectoredBuf, C: IoBuf>(
        &mut self,
        buf: T,
        control: C,
    ) -> impl Future<Output = BufResult<usize, Self::VectoredBufferReadyFuture<T, C>>> {
        (**self).write_zerocopy_vectored_with_ancillary(buf, control)
    }
}

impl<A: AsyncWriteAncillaryZerocopy + ?Sized, #[cfg(feature = "allocator_api")] Alloc: Allocator>
    AsyncWriteAncillaryZerocopy for t_alloc!(Box, A, Alloc)
{
    type BufferReadyFuture<T: IoBuf, C: IoBuf> = A::BufferReadyFuture<T, C>;
    type VectoredBufferReadyFuture<T: IoVectoredBuf, C: IoBuf> = A::VectoredBufferReadyFuture<T, C>;

    fn write_zerocopy_with_ancillary<T: IoBuf, C: IoBuf>(
        &mut self,
        buf: T,
        control: C,
    ) -> impl Future<Output = BufResult<usize, Self::BufferReadyFuture<T, C>>> {
        (**self).write_zerocopy_with_ancillary(buf, control)
    }

    fn write_zerocopy_vectored_with_ancillary<T: IoVectoredBuf, C: IoBuf>(
        &mut self,
        buf: T,
        control: C,
    ) -> impl Future<Output = BufResult<usize, Self::VectoredBufferReadyFuture<T, C>>> {
        (**self).write_zerocopy_vectored_with_ancillary(buf, control)
    }
}

/// Trait for asynchronous read with ancillary (control) data that returns
/// managed buffers. Intended for connected stream sockets (TCP, Unix streams)
/// where no source address is needed.
pub trait AsyncReadAncillaryManaged: AsyncReadManaged {
    /// Read data into a managed buffer with ancillary data.
    ///
    /// # Implementation Note
    ///
    /// - If `len` == 0, implementation should use buffer's size as `len`
    /// - If `len` > 0, `min(len, buffer_size)` will be the max number of bytes
    ///   to be read.
    async fn read_managed_with_ancillary<C: IoBufMut>(
        &mut self,
        len: usize,
        control: C,
    ) -> io::Result<Option<(BufferRef, C, ReturnFlags)>>;
}

impl<A: AsyncReadAncillaryManaged + ?Sized> AsyncReadAncillaryManaged for &mut A {
    #[inline]
    async fn read_managed_with_ancillary<C: IoBufMut>(
        &mut self,
        len: usize,
        control: C,
    ) -> io::Result<Option<(BufferRef, C, ReturnFlags)>> {
        (**self).read_managed_with_ancillary(len, control).await
    }
}

impl<A: AsyncReadAncillaryManaged + ?Sized, #[cfg(feature = "allocator_api")] Alloc: Allocator>
    AsyncReadAncillaryManaged for t_alloc!(Box, A, Alloc)
{
    #[inline]
    async fn read_managed_with_ancillary<C: IoBufMut>(
        &mut self,
        len: usize,
        control: C,
    ) -> io::Result<Option<(BufferRef, C, ReturnFlags)>> {
        (**self).read_managed_with_ancillary(len, control).await
    }
}

/// Trait for asynchronous read with ancillary (control) data that returns
/// multiple managed buffers. Intended for connected stream sockets (TCP, Unix
/// streams) where no source address is needed.
pub trait AsyncReadAncillaryMulti {
    /// A wrapped type for the payload data and the ancillary data.
    type Return;

    /// Read data and ancillary data into multiple managed buffers.
    fn read_multi_with_ancillary(
        &mut self,
        control_len: usize,
    ) -> impl Stream<Item = io::Result<Self::Return>>;
}

impl<A: AsyncReadAncillaryMulti + ?Sized> AsyncReadAncillaryMulti for &mut A {
    type Return = A::Return;

    #[inline]
    fn read_multi_with_ancillary(
        &mut self,
        control_len: usize,
    ) -> impl Stream<Item = io::Result<Self::Return>> {
        (**self).read_multi_with_ancillary(control_len)
    }
}

impl<A: AsyncReadAncillaryMulti + ?Sized, #[cfg(feature = "allocator_api")] Alloc: Allocator>
    AsyncReadAncillaryMulti for t_alloc!(Box, A, Alloc)
{
    type Return = A::Return;

    #[inline]
    fn read_multi_with_ancillary(
        &mut self,
        control_len: usize,
    ) -> impl Stream<Item = io::Result<Self::Return>> {
        (**self).read_multi_with_ancillary(control_len)
    }
}
