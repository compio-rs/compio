use compio_buf::{BufResult, IoBufMut};
use compio_driver::FixedBuf;
use compio_runtime::io::{AsyncReadFixed, AsyncWriteFixed};

cfg_select! {
    windows => {
        mod windows;
        pub use windows::*;
    }
    unix => {
        mod unix;
        pub use unix::*;
    }
    _ => {}
}

/// Constructs a handle to the standard input of the current process.
///
/// Use [`AsyncReadFixed`] to read into a buffer from the runtime's fixed pool.
///
/// ## Platform specific
/// * Windows: This handle is best used for non-interactive uses, such as when a
///   file is piped into the application. For technical reasons, if `stdin` is a
///   console handle, the read method is implemented by using an ordinary
///   blocking read on a separate thread, and it is impossible to cancel that
///   read. This can make shutdown of the runtime hang until the user presses
///   enter.
///
/// [`AsyncRead`]: compio_io::AsyncRead
pub fn stdin() -> Stdin {
    Stdin::new()
}

impl AsyncReadFixed for Stdin {
    #[inline]
    async fn read_fixed<B: FixedBuf + IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        (&*self).read_fixed(buf).await
    }
}

/// Constructs a handle to the standard output of the current process.
///
/// Use [`AsyncWriteFixed`] to write a buffer from the runtime's fixed pool.
///
/// Concurrent writes to stdout must be executed with care: Only individual
/// writes to this [`AsyncWrite`] are guaranteed to be intact. In particular
/// you should be aware that writes using [`write_all`] are not guaranteed
/// to occur as a single write, so multiple threads writing data with
/// [`write_all`] may result in interleaved output.
///
/// [`AsyncWrite`]: compio_io::AsyncWrite
/// [`write_all`]: compio_io::AsyncWriteExt::write_all
pub fn stdout() -> Stdout {
    Stdout::new()
}

impl AsyncWriteFixed for Stdout {
    #[inline]
    async fn write_fixed<B: FixedBuf>(&mut self, buf: B) -> BufResult<usize, B> {
        (&*self).write_fixed(buf).await
    }
}

/// Constructs a handle to the standard error of the current process.
///
/// Use [`AsyncWriteFixed`] to write a buffer from the runtime's fixed pool.
///
/// Concurrent writes to stderr must be executed with care: Only individual
/// writes to this [`AsyncWrite`] are guaranteed to be intact. In particular
/// you should be aware that writes using [`write_all`] are not guaranteed
/// to occur as a single write, so multiple threads writing data with
/// [`write_all`] may result in interleaved output.
///
/// [`AsyncWrite`]: compio_io::AsyncWrite
/// [`write_all`]: compio_io::AsyncWriteExt::write_all
pub fn stderr() -> Stderr {
    Stderr::new()
}

impl AsyncWriteFixed for Stderr {
    #[inline]
    async fn write_fixed<B: FixedBuf>(&mut self, buf: B) -> BufResult<usize, B> {
        (&*self).write_fixed(buf).await
    }
}
