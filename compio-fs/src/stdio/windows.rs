use std::{
    io::{self, IsTerminal, Read, Write},
    os::windows::io::{AsRawHandle, BorrowedHandle, RawHandle},
    ptr::NonNull,
    sync::OnceLock,
    task::Poll,
};

#[cfg(not(feature = "read_buf"))]
use compio_buf::IoBufMutExt;
use compio_buf::{BufResult, IntoInner, IoBuf, IoBufMut};
use compio_driver::{
    AsFd, AsRawFd, BorrowedFd, BufferRef, FixedBuf, FixedRef, OpCode, OpType, RawFd,
    ResultTakeBuffer, SharedFd,
    op::{BufResultExt, Read as OpRead, ReadFixed, ReadManaged, Write as OpWrite, WriteFixed},
};
use compio_io::{AsyncRead, AsyncWrite};
use compio_runtime::{
    Runtime,
    io::{AsyncReadFixed, AsyncReadManaged, AsyncReadMulti, AsyncWriteFixed},
};
use futures_util::{Stream, StreamExt};
use windows_sys::Win32::System::IO::OVERLAPPED;

#[cfg(doc)]
use super::{stderr, stdin, stdout};

// Console handles use blocking I/O. Report the lease to the driver just as
// ReadFixed and WriteFixed do, before dispatching work to the blocking pool.
struct StdIo<S, B> {
    stream: S,
    buffer: B,
    fixed: Option<fn(&B) -> &FixedRef>,
}

impl<S, B> StdIo<S, B> {
    fn new(stream: S, buffer: B) -> Self {
        Self {
            stream,
            buffer,
            fixed: None,
        }
    }

    fn fixed(stream: S, buffer: B) -> Self
    where
        B: FixedBuf,
    {
        Self {
            stream,
            buffer,
            fixed: Some(B::fixed_buffer),
        }
    }
}

impl<S, B> IntoInner for StdIo<S, B> {
    type Inner = B;

    fn into_inner(self) -> B {
        self.buffer
    }
}

// Only sealed FixedBuf views have storage guaranteed to live outside the
// operation. Reborrowing the operation in `operate` can invalidate pointers
// into ordinary inline buffers, so borrow those only on the worker.
//
// SAFETY: The fixed slot stays exclusively leased until the read completes.
// The worker accesses its bytes without touching the runtime-local pool.
unsafe impl<B: IoBufMut> OpCode for StdIo<io::Stdin, B> {
    #[cfg(feature = "read_buf")]
    type Control = Option<NonNull<[std::mem::MaybeUninit<u8>]>>;
    #[cfg(not(feature = "read_buf"))]
    type Control = Option<NonNull<[u8]>>;

    fn fixed_buffer(&self) -> Option<&FixedRef> {
        self.fixed.map(|get| get(&self.buffer))
    }

    unsafe fn init(&mut self, ctrl: &mut Self::Control) {
        if self.fixed.is_some() {
            // SAFETY: `read_buf` only writes initialized bytes.
            #[cfg(feature = "read_buf")]
            let slice = unsafe { self.buffer.as_uninit() };
            #[cfg(not(feature = "read_buf"))]
            let slice = self.buffer.ensure_init();
            *ctrl = Some(NonNull::from(slice));
        }
    }

    fn op_type(&self, _: &Self::Control) -> OpType {
        OpType::Blocking
    }

    unsafe fn operate(
        &mut self,
        ctrl: &mut Self::Control,
        _optr: *mut OVERLAPPED,
    ) -> Poll<io::Result<usize>> {
        let slice = match ctrl {
            // SAFETY: The fixed lease owns this out-of-line range exclusively.
            Some(ptr) => unsafe { ptr.as_mut() },
            // SAFETY: `read_buf` only writes initialized bytes.
            #[cfg(feature = "read_buf")]
            None => unsafe { self.buffer.as_uninit() },
            #[cfg(not(feature = "read_buf"))]
            None => self.buffer.ensure_init(),
        };
        #[cfg(feature = "read_buf")]
        {
            let mut buf = io::BorrowedBuf::from(slice);
            let mut cursor = buf.unfilled();
            self.stream.read_buf(cursor.reborrow())?;
            Poll::Ready(Ok(cursor.written()))
        }
        #[cfg(not(feature = "read_buf"))]
        self.stream.read(slice).into()
    }
}

struct Output<W>(W);

// SAFETY: The worker owns the writer and only reads initialized bytes.
// Fixed writes retain the lease without accessing the pool on the worker.
unsafe impl<W: Write + Send, B: IoBuf> OpCode for StdIo<Output<W>, B> {
    type Control = Option<NonNull<[u8]>>;

    fn fixed_buffer(&self) -> Option<&FixedRef> {
        self.fixed.map(|get| get(&self.buffer))
    }

    unsafe fn init(&mut self, ctrl: &mut Self::Control) {
        if self.fixed.is_some() {
            *ctrl = Some(NonNull::from(self.buffer.as_init()));
        }
    }

    fn op_type(&self, _: &Self::Control) -> OpType {
        OpType::Blocking
    }

    unsafe fn operate(
        &mut self,
        ctrl: &mut Self::Control,
        _optr: *mut OVERLAPPED,
    ) -> Poll<io::Result<usize>> {
        let slice = match ctrl {
            // SAFETY: The fixed lease keeps this out-of-line range alive.
            Some(ptr) => unsafe { ptr.as_ref() },
            None => self.buffer.as_init(),
        };
        self.stream.0.write(slice).into()
    }
}

#[derive(Debug)]
struct StaticFd(RawHandle);

impl AsFd for StaticFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        // SAFETY: we only use it for console handles.
        BorrowedFd::File(unsafe { BorrowedHandle::borrow_raw(self.0) })
    }
}

impl AsRawFd for StaticFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0 as _
    }
}

static STDIN_ISATTY: OnceLock<bool> = OnceLock::new();

/// A handle to the standard input stream of a process.
///
/// See [`stdin`].
#[derive(Debug, Clone)]
pub struct Stdin {
    fd: SharedFd<StaticFd>,
    isatty: bool,
}

impl Stdin {
    pub(crate) fn new() -> Self {
        let stdin = io::stdin();
        let isatty = *STDIN_ISATTY.get_or_init(|| {
            stdin.is_terminal()
                || Runtime::with_current(|r| r.attach(stdin.as_raw_handle() as _)).is_err()
        });
        Self {
            fd: SharedFd::new(StaticFd(stdin.as_raw_handle())),
            isatty,
        }
    }
}

impl AsyncRead for Stdin {
    async fn read<B: IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        let res = if self.isatty {
            let op = StdIo::new(io::stdin(), buf);
            compio_runtime::submit(op).await.into_inner()
        } else {
            let op = OpRead::new(self.fd.clone(), buf);
            compio_runtime::submit(op).await.into_inner()
        };
        unsafe { res.map_advanced() }
    }
}

impl AsyncReadFixed for &Stdin {
    async fn read_fixed<B: FixedBuf + IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        let res = if self.isatty {
            let op = StdIo::fixed(io::stdin(), buf);
            compio_runtime::submit(op).await.into_inner()
        } else {
            let op = ReadFixed::new(self.fd.clone(), buf);
            compio_runtime::submit(op).await.into_inner()
        };
        // SAFETY: Both reads initialized the reported prefix of the view.
        unsafe { res.map_advanced() }
    }
}

impl AsyncReadManaged for Stdin {
    async fn read_managed(&mut self, len: usize) -> io::Result<Option<BufferRef>> {
        (&*self).read_managed(len).await
    }
}

impl AsyncReadManaged for &Stdin {
    async fn read_managed(&mut self, len: usize) -> io::Result<Option<BufferRef>> {
        let runtime = Runtime::current();
        let buffer_pool = runtime.buffer_pool()?;
        if self.isatty {
            let buf = buffer_pool.pop()?;
            let op = StdIo::new(io::stdin(), buf);
            unsafe { compio_runtime::submit(op).await.take_buffer() }
        } else {
            let op = ReadManaged::new(self.fd.clone(), &buffer_pool, len)?;
            unsafe { compio_runtime::submit(op).await.take_buffer() }
        }
    }
}

impl AsyncReadMulti for Stdin {
    fn read_multi(&mut self, len: usize) -> impl Stream<Item = io::Result<BufferRef>> {
        futures_util::stream::once(self.read_managed(len))
            .filter_map(|res| std::future::ready(res.transpose()))
    }
}

impl AsyncReadMulti for &Stdin {
    fn read_multi(&mut self, len: usize) -> impl Stream<Item = io::Result<BufferRef>> {
        futures_util::stream::once(self.read_managed(len))
            .filter_map(|res| std::future::ready(res.transpose()))
    }
}

impl AsRawFd for Stdin {
    fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

static STDOUT_ISATTY: OnceLock<bool> = OnceLock::new();

/// A handle to the standard output stream of a process.
///
/// See [`stdout`].
#[derive(Debug, Clone)]
pub struct Stdout {
    fd: SharedFd<StaticFd>,
    isatty: bool,
}

impl Stdout {
    pub(crate) fn new() -> Self {
        let stdout = io::stdout();
        let isatty = *STDOUT_ISATTY.get_or_init(|| {
            stdout.is_terminal()
                || Runtime::with_current(|r| r.attach(stdout.as_raw_handle() as _)).is_err()
        });
        Self {
            fd: SharedFd::new(StaticFd(stdout.as_raw_handle())),
            isatty,
        }
    }
}

impl AsRawFd for Stdout {
    fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

static STDERR_ISATTY: OnceLock<bool> = OnceLock::new();

/// A handle to the standard output stream of a process.
///
/// See [`stderr`].
#[derive(Debug, Clone)]
pub struct Stderr {
    fd: SharedFd<StaticFd>,
    isatty: bool,
}

impl Stderr {
    pub(crate) fn new() -> Self {
        let stderr = io::stderr();
        let isatty = *STDERR_ISATTY.get_or_init(|| {
            stderr.is_terminal()
                || Runtime::with_current(|r| r.attach(stderr.as_raw_handle() as _)).is_err()
        });
        Self {
            fd: SharedFd::new(StaticFd(stderr.as_raw_handle())),
            isatty,
        }
    }
}

impl AsRawFd for Stderr {
    fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

macro_rules! impl_output {
    ($ty:ty, $stream:ident) => {
        impl AsyncWrite for $ty {
            async fn write<B: IoBuf>(&mut self, buf: B) -> BufResult<usize, B> {
                if self.isatty {
                    let op = StdIo::new(Output(io::$stream()), buf);
                    compio_runtime::submit(op).await.into_inner()
                } else {
                    let op = OpWrite::new(self.fd.clone(), buf);
                    compio_runtime::submit(op).await.into_inner()
                }
            }

            async fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }

            async fn shutdown(&mut self) -> io::Result<()> {
                self.flush().await
            }
        }

        impl AsyncWriteFixed for &$ty {
            async fn write_fixed<B: FixedBuf>(&mut self, buf: B) -> BufResult<usize, B> {
                if self.isatty {
                    let op = StdIo::fixed(Output(io::$stream()), buf);
                    compio_runtime::submit(op).await.into_inner()
                } else {
                    let op = WriteFixed::new(self.fd.clone(), buf);
                    compio_runtime::submit(op).await.into_inner()
                }
            }
        }
    };
}

impl_output!(Stdout, stdout);
impl_output!(Stderr, stderr);
