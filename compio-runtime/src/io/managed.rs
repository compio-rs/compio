#[cfg(feature = "allocator_api")]
use std::alloc::Allocator;
use std::{
    io::{self, Cursor},
    rc::Rc,
    sync::Arc,
};

use compio_buf::{IoBufExt, t_alloc};
use compio_driver::BufferRef;

/// # AsyncReadManaged
///
/// Async read with buffer pool.
pub trait AsyncReadManaged {
    /// Read some bytes from this source and return a [`BufferRef`].
    ///
    /// Returning `Ok(None)` is similar to `Ok(0)` for normal `AsyncRead`.
    ///
    /// # Implementation Note
    ///
    /// - If `len` == 0, implementation should use buffer's size as `len`
    /// - If `len` > 0, `min(len, buffer_size)` will be the max number of bytes
    ///   to be read.
    async fn read_managed(&mut self, len: usize) -> io::Result<Option<BufferRef>>;
}

impl<A: AsyncReadManaged + ?Sized> AsyncReadManaged for &mut A {
    #[inline]
    async fn read_managed(&mut self, len: usize) -> io::Result<Option<BufferRef>> {
        (**self).read_managed(len).await
    }
}

impl<R: AsyncReadManaged + ?Sized, #[cfg(feature = "allocator_api")] A: Allocator> AsyncReadManaged
    for t_alloc!(Box, R, A)
{
    #[inline]
    async fn read_managed(&mut self, len: usize) -> io::Result<Option<BufferRef>> {
        (**self).read_managed(len).await
    }
}

/// # AsyncReadManagedAt
///
/// Async read with buffer pool and position.
pub trait AsyncReadManagedAt {
    /// Read some bytes from this source at position and return a
    /// [`BufferRef`].
    ///
    /// Returning `Ok(None)` is similar to `Ok(0)` for normal `AsyncReadAt`.
    ///
    /// # Implementation Note
    ///
    /// - If `len` == 0, implementation should use buffer's size as `len`
    /// - If `len` > 0, `min(len, buffer_size)` will be the max number of bytes
    ///   to be read.
    async fn read_managed_at(&self, len: usize, pos: u64) -> io::Result<Option<BufferRef>>;
}

macro_rules! impl_read_managed_at {
    (@ptr $($ty:ty),*) => {
        $(
            impl<A: AsyncReadManagedAt + ?Sized> AsyncReadManagedAt for $ty {
                #[inline]
                async fn read_managed_at(&self, len: usize, pos: u64) -> io::Result<Option<BufferRef>> {
                    (**self).read_managed_at(len, pos).await
                }
            }
        )*
    };

    (@ptra $($ty:ident),*) => {
        $(
            #[cfg(feature = "allocator_api")]
            impl<R: AsyncReadManagedAt + ?Sized, A: Allocator> AsyncReadManagedAt for $ty<R, A> {
                #[inline]
                async fn read_managed_at(&self, len: usize, pos: u64) -> io::Result<Option<BufferRef>> {
                    (**self).read_managed_at(len, pos).await
                }
            }
            #[cfg(not(feature = "allocator_api"))]
            impl_read_managed_at!(@ptr $ty<A>);
        )*
    };
}

impl_read_managed_at!(@ptr &A, &mut A);
impl_read_managed_at!(@ptra Box, Rc, Arc);

impl<A: AsyncReadManagedAt> AsyncReadManaged for Cursor<A> {
    async fn read_managed(&mut self, len: usize) -> io::Result<Option<BufferRef>> {
        let pos = self.position();
        let Some(buf) = self.get_ref().read_managed_at(len, pos).await? else {
            return Ok(None);
        };
        self.set_position(pos + buf.buf_len() as u64);
        Ok(Some(buf))
    }
}
