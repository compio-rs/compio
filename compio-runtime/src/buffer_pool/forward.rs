use std::{borrow::Borrow, io};

use compio_buf::{BufResult, IoBuf, IoBufMut, IoVectoredBuf, IoVectoredBufMut};
use compio_driver::BufferPoolHandle;
use compio_io::{
    AsyncRead, AsyncReadAt, AsyncReadManaged, AsyncReadManagedAt, AsyncReadMulti, AsyncReadMultiAt,
    AsyncWrite, AsyncWriteAt, AsyncWriteZerocopy,
    ancillary::{
        AsyncReadAncillary, AsyncReadAncillaryManaged, AsyncReadAncillaryMulti,
        AsyncWriteAncillary, AsyncWriteAncillaryZerocopy, ReturnFlags,
    },
};
use futures_util::Stream;

use super::WithBufferPool;

// Borrow the registration for each operation: finishing a forwarded read or
// write must not retire the pool still owned by the outer I/O wrapper.
macro_rules! forward {
    ($trait:ident, $receiver:ty, $access:ident;
        $(type $assoc:ident $(<$($aty:ident: $abound:path),+>)? = $associated:ty;)*
        $(async fn $method:ident $(<$($gen:ident: $bound:path),+>)?
            ($($arg:ident: $arg_ty:ty),*) -> $result:ty;)*
    ) => {
        impl<R: $trait, P: Borrow<BufferPoolHandle>> $trait for WithBufferPool<R, P> {
            $(type $assoc $(<$($aty: $abound),+>)? = $associated;)*
            $(async fn $method $(<$($gen: $bound),+>)? (self: $receiver, $($arg: $arg_ty),*) -> $result {
                self.$access().map(|inner| R::$method(inner, $($arg),*)).await
            })*
        }
    };
}

forward!(AsyncRead, &mut Self, as_mut;
    async fn read<B: IoBufMut>(buf: B) -> BufResult<usize, B>;
    async fn read_vectored<B: IoVectoredBufMut>(buf: B) -> BufResult<usize, B>;
);
forward!(AsyncReadAt, &Self, as_ref;
    async fn read_at<B: IoBufMut>(buf: B, pos: u64) -> BufResult<usize, B>;
    async fn read_vectored_at<B: IoVectoredBufMut>(buf: B, pos: u64) -> BufResult<usize, B>;
);
forward!(AsyncReadManaged, &mut Self, as_mut;
    type Buffer = R::Buffer;
    async fn read_managed(len: usize) -> io::Result<Option<Self::Buffer>>;
);
forward!(AsyncReadManagedAt, &Self, as_ref;
    type Buffer = R::Buffer;
    async fn read_managed_at(len: usize, pos: u64) -> io::Result<Option<Self::Buffer>>;
);
forward!(AsyncWrite, &mut Self, as_mut;
    async fn write<B: IoBuf>(buf: B) -> BufResult<usize, B>;
    async fn write_vectored<B: IoVectoredBuf>(buf: B) -> BufResult<usize, B>;
    async fn flush() -> io::Result<()>;
    async fn shutdown() -> io::Result<()>;
);
forward!(AsyncWriteAt, &mut Self, as_mut;
    async fn write_at<B: IoBuf>(buf: B, pos: u64) -> BufResult<usize, B>;
    async fn write_vectored_at<B: IoVectoredBuf>(buf: B, pos: u64) -> BufResult<usize, B>;
);
forward!(AsyncReadAncillary, &mut Self, as_mut;
    async fn read_with_ancillary<B: IoBufMut, C: IoBufMut>(buf: B, control: C) -> BufResult<(usize, usize, ReturnFlags), (B, C)>;
    async fn read_vectored_with_ancillary<B: IoVectoredBufMut, C: IoBufMut>(buf: B, control: C) -> BufResult<(usize, usize, ReturnFlags), (B, C)>;
);
forward!(AsyncReadAncillaryManaged, &mut Self, as_mut;
    async fn read_managed_with_ancillary<C: IoBufMut>(len: usize, control: C) -> io::Result<Option<(Self::Buffer, C, ReturnFlags)>>;
);
forward!(AsyncWriteAncillary, &mut Self, as_mut;
    async fn write_with_ancillary<B: IoBuf, C: IoBuf>(buf: B, control: C) -> BufResult<usize, (B, C)>;
    async fn write_vectored_with_ancillary<B: IoVectoredBuf, C: IoBuf>(buf: B, control: C) -> BufResult<usize, (B, C)>;
);
forward!(AsyncWriteZerocopy, &mut Self, as_mut;
    type BufferReadyFuture<B: IoBuf> = R::BufferReadyFuture<B>;
    type VectoredBufferReadyFuture<B: IoVectoredBuf> = R::VectoredBufferReadyFuture<B>;
    async fn write_zerocopy<B: IoBuf>(buf: B) -> BufResult<usize, Self::BufferReadyFuture<B>>;
    async fn write_zerocopy_vectored<B: IoVectoredBuf>(buf: B) -> BufResult<usize, Self::VectoredBufferReadyFuture<B>>;
);
forward!(AsyncWriteAncillaryZerocopy, &mut Self, as_mut;
    type BufferReadyFuture<B: IoBuf, C: IoBuf> = R::BufferReadyFuture<B, C>;
    type VectoredBufferReadyFuture<B: IoVectoredBuf, C: IoBuf> = R::VectoredBufferReadyFuture<B, C>;
    async fn write_zerocopy_with_ancillary<B: IoBuf, C: IoBuf>(buf: B, control: C) -> BufResult<usize, Self::BufferReadyFuture<B, C>>;
    async fn write_zerocopy_vectored_with_ancillary<B: IoVectoredBuf, C: IoBuf>(buf: B, control: C) -> BufResult<usize, Self::VectoredBufferReadyFuture<B, C>>;
);

impl<R: AsyncReadMulti, P: Borrow<BufferPoolHandle>> AsyncReadMulti for WithBufferPool<R, P> {
    fn read_multi(&mut self, len: usize) -> impl Stream<Item = io::Result<Self::Buffer>> {
        self.as_mut().map(|inner| R::read_multi(inner, len))
    }
}

impl<R: AsyncReadMultiAt, P: Borrow<BufferPoolHandle>> AsyncReadMultiAt for WithBufferPool<R, P> {
    fn read_multi_at(&self, len: usize, pos: u64) -> impl Stream<Item = io::Result<Self::Buffer>> {
        self.as_ref().map(|inner| R::read_multi_at(inner, len, pos))
    }
}

impl<R: AsyncReadAncillaryMulti, P: Borrow<BufferPoolHandle>> AsyncReadAncillaryMulti
    for WithBufferPool<R, P>
{
    type Return = R::Return;

    fn read_multi_with_ancillary(
        &mut self,
        control_len: usize,
    ) -> impl Stream<Item = io::Result<Self::Return>> {
        self.as_mut()
            .map(|inner| R::read_multi_with_ancillary(inner, control_len))
    }
}
