use std::mem::MaybeUninit;

use crate::*;

/// A view of the underlying buffer's spare capacity.
///
/// [`Uninit`] can be created with [`IoBufMutExt::uninit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Uninit<T>(T);

impl<T: IoBufMut> Uninit<T> {
    pub(crate) fn new(buffer: T) -> Self {
        Self(buffer)
    }
}

impl<T> Uninit<T> {
    /// Gets a reference to the underlying buffer.
    ///
    /// This method escapes the slice's view.
    pub fn as_inner(&self) -> &T {
        &self.0
    }

    /// Gets a mutable reference to the underlying buffer.
    ///
    /// This method escapes the slice's view.
    pub fn as_inner_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

impl<T: IoBuf> Uninit<T> {
    /// Offset at which the underlying buffer's spare capacity starts.
    pub fn begin(&self) -> usize {
        self.0.buf_len()
    }
}

impl<T: IoBuf> IoBuf for Uninit<T> {
    fn as_init(&self) -> &[u8] {
        let bytes = self.0.as_init();
        &bytes[bytes.len()..]
    }
}

impl<T: IoBufMut> IoBufMut for Uninit<T> {
    unsafe fn as_uninit(&mut self) -> &mut [MaybeUninit<u8>] {
        let len = self.begin();
        // SAFETY: The initialized prefix `..len` is sliced off.
        let slice = unsafe { self.0.as_uninit() };
        &mut slice[len..]
    }

    fn reserve(&mut self, len: usize) -> Result<(), ReserveError> {
        self.0.reserve(len)
    }

    fn reserve_exact(&mut self, len: usize) -> Result<(), ReserveExactError> {
        self.0.reserve_exact(len)
    }
}

impl<T: SetLen + IoBuf> SetLen for Uninit<T> {
    unsafe fn set_len(&mut self, len: usize) {
        // SAFETY: The caller initialized `len` bytes after the existing prefix.
        unsafe { self.0.set_len(self.begin() + len) }
    }
}

impl<T> IntoInner for Uninit<T> {
    type Inner = T;

    fn into_inner(self) -> Self::Inner {
        self.0
    }
}
