#[cfg(feature = "allocator_api")]
use std::alloc::Allocator;
use std::{io::Cursor, rc::Rc, sync::Arc};

use compio_buf::{BufResult, IoBufMut, buf_try, t_alloc};
use compio_driver::FixedBuf;

/// Read into a caller-supplied fixed buffer or owned view.
pub trait AsyncReadFixed {
    /// Read into the beginning of `buf` and return it with the byte count.
    /// The reader must mark the bytes read as initialized without shrinking
    /// an existing prefix.
    ///
    /// # Errors
    ///
    /// The original buffer is returned on error. Compio returns
    /// [`InvalidInput`](std::io::ErrorKind::InvalidInput) if the buffer came
    /// from another runtime.
    async fn read_fixed<B: FixedBuf + IoBufMut>(&mut self, buf: B) -> BufResult<usize, B>;
}

/// Read into a caller-supplied fixed buffer or owned view at a byte offset.
pub trait AsyncReadFixedAt {
    /// Like [`AsyncReadFixed::read_fixed`], but reads at `pos`.
    async fn read_fixed_at<B: FixedBuf + IoBufMut>(&self, buf: B, pos: u64) -> BufResult<usize, B>;
}

impl<R: AsyncReadFixed + ?Sized> AsyncReadFixed for &mut R {
    #[inline]
    async fn read_fixed<B: FixedBuf + IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        (**self).read_fixed(buf).await
    }
}

impl<R: AsyncReadFixed + ?Sized, #[cfg(feature = "allocator_api")] A: Allocator> AsyncReadFixed
    for t_alloc!(Box, R, A)
{
    #[inline]
    async fn read_fixed<B: FixedBuf + IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        (**self).read_fixed(buf).await
    }
}

macro_rules! impl_read_fixed_at {
    (@ptr $($ty:ty),*) => {
        $(
            impl<A: AsyncReadFixedAt + ?Sized> AsyncReadFixedAt for $ty {
                #[inline]
                async fn read_fixed_at<B: FixedBuf + IoBufMut>(
                    &self,
                    buf: B,
                    pos: u64,
                ) -> BufResult<usize, B> {
                    (**self).read_fixed_at(buf, pos).await
                }
            }
        )*
    };

    (@ptra $($ty:ident),*) => {
        $(
            #[cfg(feature = "allocator_api")]
            impl<R: AsyncReadFixedAt + ?Sized, A: Allocator> AsyncReadFixedAt for $ty<R, A> {
                #[inline]
                async fn read_fixed_at<B: FixedBuf + IoBufMut>(
                    &self,
                    buf: B,
                    pos: u64,
                ) -> BufResult<usize, B> {
                    (**self).read_fixed_at(buf, pos).await
                }
            }
            #[cfg(not(feature = "allocator_api"))]
            impl_read_fixed_at!(@ptr $ty<A>);
        )*
    };
}

impl_read_fixed_at!(@ptr &A, &mut A);
impl_read_fixed_at!(@ptra Box, Rc, Arc);

impl<R: AsyncReadFixedAt> AsyncReadFixed for Cursor<R> {
    #[inline]
    async fn read_fixed<B: FixedBuf + IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        let pos = self.position();
        let (n, buf) = buf_try!(self.get_ref().read_fixed_at(buf, pos).await);
        self.set_position(pos + n as u64);
        BufResult(Ok(n), buf)
    }
}

/// Write from a caller-supplied fixed buffer or owned view.
pub trait AsyncWriteFixed {
    /// Write some of the initialized bytes of `buf` and return it with the
    /// byte count. A successful write may be shorter than the supplied data.
    ///
    /// # Errors
    ///
    /// The original buffer is returned on error. Compio returns
    /// [`InvalidInput`](std::io::ErrorKind::InvalidInput) if the buffer came
    /// from another runtime.
    async fn write_fixed<B: FixedBuf>(&mut self, buf: B) -> BufResult<usize, B>;
}

/// Write from a caller-supplied fixed buffer or owned view at a byte offset.
pub trait AsyncWriteFixedAt {
    /// Like [`AsyncWriteFixed::write_fixed`], but writes at `pos`.
    async fn write_fixed_at<B: FixedBuf>(&mut self, buf: B, pos: u64) -> BufResult<usize, B>;
}

impl<W: AsyncWriteFixed + ?Sized> AsyncWriteFixed for &mut W {
    #[inline]
    async fn write_fixed<B: FixedBuf>(&mut self, buf: B) -> BufResult<usize, B> {
        (**self).write_fixed(buf).await
    }
}

impl<W: AsyncWriteFixed + ?Sized, #[cfg(feature = "allocator_api")] A: Allocator> AsyncWriteFixed
    for t_alloc!(Box, W, A)
{
    #[inline]
    async fn write_fixed<B: FixedBuf>(&mut self, buf: B) -> BufResult<usize, B> {
        (**self).write_fixed(buf).await
    }
}

impl<W: AsyncWriteFixedAt + ?Sized> AsyncWriteFixedAt for &mut W {
    #[inline]
    async fn write_fixed_at<B: FixedBuf>(&mut self, buf: B, pos: u64) -> BufResult<usize, B> {
        (**self).write_fixed_at(buf, pos).await
    }
}

impl<W: AsyncWriteFixedAt + ?Sized, #[cfg(feature = "allocator_api")] A: Allocator>
    AsyncWriteFixedAt for t_alloc!(Box, W, A)
{
    #[inline]
    async fn write_fixed_at<B: FixedBuf>(&mut self, buf: B, pos: u64) -> BufResult<usize, B> {
        (**self).write_fixed_at(buf, pos).await
    }
}

impl<W: AsyncWriteFixedAt> AsyncWriteFixed for Cursor<W> {
    #[inline]
    async fn write_fixed<B: FixedBuf>(&mut self, buf: B) -> BufResult<usize, B> {
        let pos = self.position();
        let (n, buf) = buf_try!(self.get_mut().write_fixed_at(buf, pos).await);
        self.set_position(pos + n as u64);
        BufResult(Ok(n), buf)
    }
}
