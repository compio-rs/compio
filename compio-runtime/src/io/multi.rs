#[cfg(feature = "allocator_api")]
use std::alloc::Allocator;
use std::{io, rc::Rc, sync::Arc};

use compio_buf::t_alloc;
use compio_driver::BufferRef;
use futures_util::Stream;

use super::{AsyncReadManaged, AsyncReadManagedAt};

/// # AsyncReadMulti
///
/// Async read with buffer pool and returns a stream of managed buffers.
pub trait AsyncReadMulti: AsyncReadManaged {
    /// Read some bytes from this source and return a stream of
    /// [`BufferRef`].
    ///
    /// # Implementation Note
    ///
    /// - If `len` == 0, implementation should use buffer's size as `len`
    /// - If `len` > 0, `min(len, buffer_size)` will be the max number of bytes
    ///   to be read each time.
    fn read_multi(&mut self, len: usize) -> impl Stream<Item = io::Result<BufferRef>>;
}

impl<A: AsyncReadMulti + ?Sized> AsyncReadMulti for &mut A {
    #[inline]
    fn read_multi(&mut self, len: usize) -> impl Stream<Item = io::Result<BufferRef>> {
        (**self).read_multi(len)
    }
}

impl<R: AsyncReadMulti + ?Sized, #[cfg(feature = "allocator_api")] A: Allocator> AsyncReadMulti
    for t_alloc!(Box, R, A)
{
    #[inline]
    fn read_multi(&mut self, len: usize) -> impl Stream<Item = io::Result<BufferRef>> {
        (**self).read_multi(len)
    }
}

/// # AsyncReadMultiAt
///
/// Async read with buffer pool and position, returns a stream of managed
/// buffers.
pub trait AsyncReadMultiAt: AsyncReadManagedAt {
    /// Read some bytes from this source at position and return a stream of
    /// [`BufferRef`].
    ///
    /// # Implementation Note
    ///
    /// - If `len` == 0, implementation should use buffer's size as `len`
    /// - If `len` > 0, `min(len, buffer_size)` will be the max number of bytes
    ///   to be read each time.
    fn read_multi_at(&self, len: usize, pos: u64) -> impl Stream<Item = io::Result<BufferRef>>;
}

macro_rules! impl_read_multi_at {
    (@ptr $($ty:ty),*) => {
        $(
            impl<A: AsyncReadMultiAt + ?Sized> AsyncReadMultiAt for $ty {
                #[inline]
                fn read_multi_at(
                    &self,
                    len: usize,
                    pos: u64,
                ) -> impl Stream<Item = io::Result<BufferRef>> {
                    (**self).read_multi_at(len, pos)
                }
            }
        )*
    };

    (@ptra $($ty:ident),*) => {
        $(
            #[cfg(feature = "allocator_api")]
            impl<R: AsyncReadMultiAt + ?Sized, A: Allocator> AsyncReadMultiAt for $ty<R, A> {
                #[inline]
                fn read_multi_at(
                    &self,
                    len: usize,
                    pos: u64,
                ) -> impl Stream<Item = io::Result<BufferRef>> {
                    (**self).read_multi_at(len, pos)
                }
            }
            #[cfg(not(feature = "allocator_api"))]
            impl_read_multi_at!(@ptr $ty<A>);
        )*
    };
}

impl_read_multi_at!(@ptr &A, &mut A);
impl_read_multi_at!(@ptra Box, Rc, Arc);
