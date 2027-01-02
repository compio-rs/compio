use std::{io, ops::Deref};

use compio_buf::{BufResult, IntoInner, IoBuf, IoBufMut};
use compio_driver::{
    AsFd, AsRawFd, BorrowedFd, BufferRef, FixedBuf, RawFd, SharedFd, ToSharedFd,
    op::{
        BufResultExt, Read, ReadFixed, ReadFixedAt, ReadManaged, ReadMulti, ResultTakeBuffer,
        Write, WriteFixed, WriteFixedAt,
    },
};
use compio_io::{AsyncRead, AsyncWrite, util::Splittable};
use futures_util::Stream;
#[cfg(unix)]
use {
    compio_buf::{IoVectoredBuf, IoVectoredBufMut},
    compio_driver::op::{ReadVectored, WriteVectored},
};

use crate::{
    Attacher, Runtime, SubmitMultiStream,
    io::{
        AsyncReadFixed, AsyncReadFixedAt, AsyncReadManaged, AsyncReadMulti, AsyncWriteFixed,
        AsyncWriteFixedAt,
    },
};

#[cfg(windows)]
mod windows;

#[cfg(unix)]
mod unix;

/// A descriptor implementing [`AsyncRead`] and [`AsyncWrite`].
///
/// Use [`AsyncReadFixed`] and [`AsyncWriteFixed`] for stream I/O with a fixed
/// buffer. For seekable descriptors, [`AsyncReadFixedAt`] and
/// [`AsyncWriteFixedAt`] take an explicit byte offset.
#[derive(Debug)]
pub struct AsyncFd<T: AsFd> {
    inner: Attacher<T>,
}

impl<T: AsFd> AsyncFd<T> {
    /// Create [`AsyncFd`] and attach the source to the current runtime.
    pub fn new(source: T) -> io::Result<Self> {
        Ok(Self {
            inner: Attacher::new(source)?,
        })
    }

    /// Create [`AsyncFd`] without attaching the source.
    ///
    /// # Safety
    ///
    /// * The user should handle the attachment correctly.
    /// * `T` should be an owned fd.
    pub unsafe fn new_unchecked(source: T) -> Self {
        Self {
            inner: unsafe { Attacher::new_unchecked(source) },
        }
    }
}

impl<T: AsFd + 'static> AsyncRead for AsyncFd<T> {
    #[inline]
    async fn read<B: IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        (&*self).read(buf).await
    }

    #[cfg(unix)]
    #[inline]
    async fn read_vectored<V: IoVectoredBufMut>(&mut self, buf: V) -> BufResult<usize, V> {
        (&*self).read_vectored(buf).await
    }
}

impl<T: AsFd + 'static> AsyncRead for &AsyncFd<T> {
    async fn read<B: IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        let fd = self.inner.to_shared_fd();
        let op = Read::new(fd, buf);
        let res = crate::submit(op).await.into_inner();
        unsafe { res.map_advanced() }
    }

    #[cfg(unix)]
    async fn read_vectored<V: IoVectoredBufMut>(&mut self, buf: V) -> BufResult<usize, V> {
        use compio_driver::op::VecBufResultExt;

        let fd = self.inner.to_shared_fd();
        let op = ReadVectored::new(fd, buf);
        let res = crate::submit(op).await.into_inner();
        unsafe { res.map_vec_advanced() }
    }
}

impl<T: AsFd + 'static> AsyncReadFixed for AsyncFd<T> {
    #[inline]
    async fn read_fixed<B: FixedBuf + IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        (&*self).read_fixed(buf).await
    }
}

impl<T: AsFd + 'static> AsyncReadFixed for &AsyncFd<T> {
    async fn read_fixed<B: FixedBuf + IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        let op = ReadFixed::new(self.to_shared_fd(), buf);
        let res = crate::submit(op).await.into_inner();
        // SAFETY: A successful read initialized the reported prefix of the
        // view.
        unsafe { res.map_advanced() }
    }
}

impl<T: AsFd + 'static> AsyncReadFixedAt for AsyncFd<T> {
    async fn read_fixed_at<B: FixedBuf + IoBufMut>(&self, buf: B, pos: u64) -> BufResult<usize, B> {
        let op = ReadFixedAt::new(self.to_shared_fd(), pos, buf);
        let res = crate::submit(op).await.into_inner();
        // SAFETY: A successful read initialized the reported prefix of the
        // view.
        unsafe { res.map_advanced() }
    }
}

impl<T: AsFd + 'static> AsyncReadManaged for AsyncFd<T> {
    async fn read_managed(&mut self, len: usize) -> io::Result<Option<BufferRef>> {
        (&*self).read_managed(len).await
    }
}

impl<T: AsFd + 'static> AsyncReadManaged for &AsyncFd<T> {
    async fn read_managed(&mut self, len: usize) -> io::Result<Option<BufferRef>> {
        let fd = self.to_shared_fd();
        let res = Runtime::with_current(|rt| {
            let op = ReadManaged::new(fd, &rt.buffer_pool()?, len)?;
            io::Result::Ok(rt.submit(op))
        })?
        .await;
        unsafe { res.take_buffer() }
    }
}

impl<T: AsFd + 'static> AsyncFd<T> {
    /// Identical to [`AsyncReadMulti::read_multi`] but without borrowing `self`
    /// mutably.
    #[doc(hidden)]
    pub fn read_multi_shared(&self, len: usize) -> impl Stream<Item = io::Result<BufferRef>> {
        let fd = self.to_shared_fd();
        read_multi(fd, len)
    }
}

impl<T: AsFd + 'static> AsyncReadMulti for AsyncFd<T> {
    fn read_multi(&mut self, len: usize) -> impl Stream<Item = io::Result<BufferRef>> {
        let fd = self.to_shared_fd();
        read_multi(fd, len)
    }
}

impl<T: AsFd + 'static> AsyncReadMulti for &AsyncFd<T> {
    fn read_multi(&mut self, len: usize) -> impl Stream<Item = io::Result<BufferRef>> {
        let fd = self.to_shared_fd();
        read_multi(fd, len)
    }
}

fn read_multi<T: AsFd + 'static>(
    fd: SharedFd<T>,
    len: usize,
) -> impl Stream<Item = io::Result<BufferRef>> {
    SubmitMultiStream::new(move || {
        Runtime::with_current(|rt| {
            let pool = rt.buffer_pool()?;
            let op = ReadMulti::new(fd.clone(), &pool, len)?;
            Ok(rt.submit_multi(op).into_managed(pool))
        })
    })
}

impl<T: AsFd + 'static> AsyncWrite for AsyncFd<T> {
    #[inline]
    async fn write<B: IoBuf>(&mut self, buf: B) -> BufResult<usize, B> {
        (&*self).write(buf).await
    }

    #[cfg(unix)]
    #[inline]
    async fn write_vectored<V: IoVectoredBuf>(&mut self, buf: V) -> BufResult<usize, V> {
        (&*self).write_vectored(buf).await
    }

    #[inline]
    async fn flush(&mut self) -> io::Result<()> {
        (&*self).flush().await
    }

    #[inline]
    async fn shutdown(&mut self) -> io::Result<()> {
        (&*self).shutdown().await
    }
}

impl<T: AsFd + 'static> AsyncWrite for &AsyncFd<T> {
    async fn write<B: IoBuf>(&mut self, buf: B) -> BufResult<usize, B> {
        let fd = self.inner.to_shared_fd();
        let op = Write::new(fd, buf);
        crate::submit(op).await.into_inner()
    }

    #[cfg(unix)]
    async fn write_vectored<V: IoVectoredBuf>(&mut self, buf: V) -> BufResult<usize, V> {
        let fd = self.inner.to_shared_fd();
        let op = WriteVectored::new(fd, buf);
        crate::submit(op).await.into_inner()
    }

    async fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }

    async fn shutdown(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<T: AsFd + 'static> AsyncWriteFixed for AsyncFd<T> {
    #[inline]
    async fn write_fixed<B: FixedBuf>(&mut self, buf: B) -> BufResult<usize, B> {
        (&*self).write_fixed(buf).await
    }
}

impl<T: AsFd + 'static> AsyncWriteFixed for &AsyncFd<T> {
    async fn write_fixed<B: FixedBuf>(&mut self, buf: B) -> BufResult<usize, B> {
        let op = WriteFixed::new(self.to_shared_fd(), buf);
        crate::submit(op).await.into_inner()
    }
}

impl<T: AsFd + 'static> AsyncWriteFixedAt for AsyncFd<T> {
    #[inline]
    async fn write_fixed_at<B: FixedBuf>(&mut self, buf: B, pos: u64) -> BufResult<usize, B> {
        (&*self).write_fixed_at(buf, pos).await
    }
}

impl<T: AsFd + 'static> AsyncWriteFixedAt for &AsyncFd<T> {
    async fn write_fixed_at<B: FixedBuf>(&mut self, buf: B, pos: u64) -> BufResult<usize, B> {
        let op = WriteFixedAt::new(self.to_shared_fd(), pos, buf);
        crate::submit(op).await.into_inner()
    }
}

impl<T: AsFd> IntoInner for AsyncFd<T> {
    type Inner = SharedFd<T>;

    fn into_inner(self) -> Self::Inner {
        self.inner.into_inner()
    }
}

impl<T: AsFd> AsFd for AsyncFd<T> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.inner.as_fd()
    }
}

impl<T: AsFd> AsRawFd for AsyncFd<T> {
    fn as_raw_fd(&self) -> RawFd {
        self.inner.as_fd().as_raw_fd()
    }
}

impl<T: AsFd> ToSharedFd<T> for AsyncFd<T> {
    fn to_shared_fd(&self) -> SharedFd<T> {
        self.inner.to_shared_fd()
    }
}

impl<T: AsFd> Clone for AsyncFd<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T: AsFd> Deref for AsyncFd<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<T: AsFd> Splittable for AsyncFd<T> {
    type ReadHalf = Self;
    type WriteHalf = Self;

    fn split(self) -> (Self::ReadHalf, Self::WriteHalf) {
        (self.clone(), self)
    }
}
