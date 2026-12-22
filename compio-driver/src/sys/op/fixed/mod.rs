use crate::{FixedBuf, sys::prelude::*};

macro_rules! fixed_op {
    ($(#[$doc:meta])* $name:ident, $ordinary:ident, $bound:ident $(, $offset:ident)?) => {
        $(#[$doc])*
        /// Uses fixed I/O on io-uring and ordinary I/O on other drivers.
        /// Submit to the proactor that owns the buffer pool.
        pub struct $name<B: FixedBuf + $bound, S>(super::$ordinary<B, S>);

        impl<B: FixedBuf + $bound, S> $name<B, S> {
            /// Create the operation with an exclusive buffer or view.
            pub fn new(fd: S, $($offset: u64,)? buffer: B) -> Self {
                Self(super::$ordinary::new(fd, $($offset,)? buffer))
            }
        }

        impl<B: FixedBuf + $bound, S> IntoInner for $name<B, S> {
            type Inner = B;

            fn into_inner(self) -> B {
                self.0.into_inner()
            }
        }
    };
}

fixed_op!(
    /// Read into a fixed buffer at the current file position.
    ReadFixed,
    Read,
    IoBufMut
);
fixed_op!(
    /// Write a fixed buffer at the current file position.
    WriteFixed,
    Write,
    IoBuf
);
fixed_op!(
    /// Read into a fixed buffer at the specified offset.
    ReadFixedAt,
    ReadAt,
    IoBufMut,
    offset
);
fixed_op!(
    /// Write a fixed buffer at the specified offset.
    WriteFixedAt,
    WriteAt,
    IoBuf,
    offset
);

cfg_select! {
    fusion => {
        mod iour;
        mod polling;
    }
    io_uring => {
        mod iour;
    }
    polling => {
        mod polling;
    }
    windows => {
        mod windows;
    }
    stub => {
        mod stub;
    }
}
