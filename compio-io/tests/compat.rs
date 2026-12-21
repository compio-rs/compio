use std::{
    cell::RefCell,
    future::{pending, poll_fn},
    io::{self, Cursor, Read},
    mem::MaybeUninit,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::{Pin, pin},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

use compio_buf::{BufResult, IoBuf, IoBufMut};
use compio_io::{
    AsyncRead, AsyncWrite,
    compat::{AsyncReadStream, AsyncStream, AsyncWriteStream, SyncStream},
};
use futures_executor::block_on;
use futures_util::{
    AsyncBufRead as _, AsyncBufReadExt, AsyncRead as _, AsyncReadExt, AsyncWrite as _,
    AsyncWriteExt,
};

#[test]
fn async_compat_read() {
    block_on(async {
        let src = &[1u8, 1, 4, 5, 1, 4, 1, 9, 1, 9, 8, 1, 0][..];
        let stream = AsyncReadStream::new(src);
        let mut stream = pin!(stream);

        let mut buf = [0; 6];
        let len = stream.read(&mut buf).await.unwrap();

        assert_eq!(len, 6);
        assert_eq!(buf, [1, 1, 4, 5, 1, 4]);

        let mut buf = [0; 20];
        let len = stream.read(&mut buf).await.unwrap();
        assert_eq!(len, 7);
        assert_eq!(&buf[..7], [1, 9, 1, 9, 8, 1, 0]);
    })
}

#[test]
fn async_compat_bufread() {
    block_on(async {
        let src = &[1u8, 1, 4, 5, 1, 4, 1, 9, 1, 9, 8, 1, 0][..];
        let stream = AsyncReadStream::new(src);
        let mut stream = pin!(stream);

        let slice = stream.fill_buf().await.unwrap();
        assert_eq!(slice, [1, 1, 4, 5, 1, 4, 1, 9, 1, 9, 8, 1, 0]);
        stream.consume_unpin(6);

        let mut buf = [0; 7];
        let len = stream.read(&mut buf).await.unwrap();

        assert_eq!(len, 7);
        assert_eq!(buf, [1, 9, 1, 9, 8, 1, 0]);
    })
}

#[test]
fn async_compat_write() {
    block_on(async {
        let dst = Cursor::new([0u8; 10]);
        let stream = AsyncWriteStream::new(dst);
        let mut stream = pin!(stream);

        let len = stream.write(&[1, 1, 4, 5, 1, 4]).await.unwrap();
        stream.flush().await.unwrap();

        assert_eq!(len, 6);
        assert_eq!(stream.get_ref().position(), 6);
        assert_eq!(stream.get_ref().get_ref(), &[1, 1, 4, 5, 1, 4, 0, 0, 0, 0]);

        let dst = Cursor::new([0u8; 10]);
        let stream = AsyncWriteStream::with_capacity(10, dst);
        let mut stream = pin!(stream);

        let len = stream
            .write(&[1, 1, 4, 5, 1, 4, 1, 9, 1, 9, 8, 1, 0])
            .await
            .unwrap();
        assert_eq!(len, 13);

        let err = stream.flush().await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WriteZero);
    })
}

#[test]
fn async_compat_flush_fail() {
    block_on(async {
        let dst = Cursor::new([0u8; 10]);
        let stream = AsyncWriteStream::new(dst);
        let mut stream = pin!(stream);
        let len = stream
            .write(&[1, 1, 4, 5, 1, 4, 1, 9, 1, 9, 8, 1, 0])
            .await
            .unwrap();
        assert_eq!(len, 13);
        let err = stream.flush().await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WriteZero);
    })
}

#[test]
fn sync_stream_into_parts_keeps_unread_buffer() {
    let mut stream = SyncStream::new(Cursor::new(b"hello".to_vec()));
    let mut buf = [0; 2];

    Read::read(&mut stream, &mut buf).unwrap_err();
    block_on(stream.fill_read_buf()).unwrap();
    assert_eq!(Read::read(&mut stream, &mut buf).unwrap(), 2);
    assert_eq!(&buf, b"he");

    let (_, remaining) = stream.into_parts();
    assert_eq!(remaining, b"llo");
}

#[test]
fn sync_stream_debug_while_read_in_flight() {
    #[derive(Debug)]
    struct PendingReader;

    impl AsyncRead for PendingReader {
        async fn read<B: IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
            pending::<()>().await;
            BufResult(Ok(0), buf)
        }
    }

    let mut stream = SyncStream::new(PendingReader);
    {
        let mut fill = pin!(stream.fill_read_buf());
        assert!(matches!(
            fill.as_mut().poll(&mut Context::from_waker(Waker::noop())),
            Poll::Pending
        ));
    }

    // Simulate a timed-out read: dropping the future leaves the read buffer
    // lent to the in-flight IO operation. Formatting must not panic.
    let debug = format!("{stream:?}");
    assert!(debug.contains("in flight"), "{debug}");
}

#[derive(Default)]
struct CountWaker(AtomicUsize);

impl CountWaker {
    fn pair() -> (Arc<Self>, Waker) {
        let counter = Arc::new(Self::default());
        let waker = Waker::from(Arc::clone(&counter));
        (counter, waker)
    }

    fn count(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

impl Wake for CountWaker {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

async fn yield_times(mut remaining: usize) {
    let mut stored = None::<Waker>;
    poll_fn(|cx| {
        if let Some(waker) = stored.take() {
            waker.wake();
        }
        if remaining == 0 {
            Poll::Ready(())
        } else {
            remaining -= 1;
            let waker = cx.waker().clone();
            waker.wake_by_ref();
            stored = Some(waker);
            Poll::Pending
        }
    })
    .await;
}

#[derive(Debug)]
struct YieldingReader {
    data: Vec<u8>,
    pos: usize,
    chunk_size: usize,
    yields: usize,
    reads: usize,
}

impl YieldingReader {
    fn new(data: &[u8], chunk_size: usize, yields: usize) -> Self {
        Self {
            data: data.to_vec(),
            pos: 0,
            chunk_size,
            yields,
            reads: 0,
        }
    }
}

impl AsyncRead for YieldingReader {
    async fn read<B: IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
        yield_times(self.yields).await;
        let end = (self.pos + self.chunk_size).min(self.data.len());
        let mut chunk = &self.data[self.pos..end];
        let BufResult(res, buf) = compio_io::AsyncRead::read(&mut chunk, buf).await;
        if let Ok(n) = res {
            self.pos += n;
        }
        self.reads += 1;
        BufResult(res, buf)
    }
}

#[derive(Debug, Default)]
struct YieldingWriter {
    written: Vec<u8>,
    flush_yields: usize,
    flushes: usize,
    closed: bool,
}

impl YieldingWriter {
    fn new(flush_yields: usize) -> Self {
        Self {
            flush_yields,
            ..Self::default()
        }
    }
}

impl AsyncWrite for YieldingWriter {
    async fn write<T: IoBuf>(&mut self, buf: T) -> BufResult<usize, T> {
        yield_times(1).await;
        let bytes = buf.as_init();
        self.written.extend_from_slice(bytes);
        BufResult(Ok(bytes.len()), buf)
    }

    async fn flush(&mut self) -> io::Result<()> {
        yield_times(self.flush_yields).await;
        self.flushes += 1;
        Ok(())
    }

    async fn shutdown(&mut self) -> io::Result<()> {
        yield_times(1).await;
        self.closed = true;
        Ok(())
    }
}

#[test]
fn async_compat_flush_drains_trailing_write_after_auto_flush() {
    block_on(async {
        let mut stream = AsyncWriteStream::with_capacity(8, YieldingWriter::new(1));
        stream.write_all(b"hello!").await.unwrap();
        stream.write_all(b" world").await.unwrap();
        stream.flush().await.unwrap();
        assert_eq!(stream.get_ref().written, b"hello! world");
        assert_eq!(stream.get_ref().flushes, 2);
    })
}

#[test]
fn async_compat_write_waits_for_pending_flush_then_flushes() {
    let mut stream = pin!(AsyncWriteStream::new(YieldingWriter::new(2)));
    let cx = &mut Context::from_waker(Waker::noop());

    assert!(matches!(
        stream.as_mut().poll_write(cx, b"hello"),
        Poll::Ready(Ok(5))
    ));
    // 1 poll in `write` + 1st poll in `flush`
    assert!(stream.as_mut().poll_flush(cx).is_pending());
    assert!(stream.as_mut().poll_flush(cx).is_pending());

    // 2nd pending poll in `flush` exerts backpressure on `poll_write`.
    assert!(stream.as_mut().poll_write(cx, b" world").is_pending());
    assert!(format!("{stream:?}").contains("AsyncWriteStream"));

    // Next `poll_write` finishes the first flush and buffers `" world"`.
    assert!(matches!(
        stream.as_mut().poll_write(cx, b" world"),
        Poll::Ready(Ok(6))
    ));

    block_on(stream.flush()).unwrap();
    assert_eq!(stream.get_ref().written, b"hello world");
    assert_eq!(stream.get_ref().flushes, 2);
}

#[test]
fn async_compat_close_while_flush_in_flight() {
    let mut stream = pin!(AsyncWriteStream::new(YieldingWriter::new(2)));
    let cx = &mut Context::from_waker(Waker::noop());

    assert!(matches!(
        stream.as_mut().poll_write(cx, b"hello"),
        Poll::Ready(Ok(5))
    ));
    // Leave `Flush` genuinely `InFlight` (still 1 pending poll remaining).
    assert!(stream.as_mut().poll_flush(cx).is_pending());
    assert!(stream.as_mut().poll_flush(cx).is_pending());
    assert!(stream.try_get_ref().is_none());

    // `poll_close` joins the in-flight `Flush`, then drives `Shutdown`.
    assert!(stream.as_mut().poll_close(cx).is_pending());
    block_on(stream.close()).unwrap();

    assert_eq!(stream.get_ref().written, b"hello");
    assert_eq!(stream.get_ref().flushes, 1);
    assert!(stream.get_ref().closed);
}

#[test]
fn async_compat_flush_joins_in_flight_shutdown() {
    let mut stream = pin!(AsyncWriteStream::new(YieldingWriter::new(1)));
    let cx = &mut Context::from_waker(Waker::noop());

    // `Shutdown` starts immediately (no pending writes) and yields once.
    assert!(stream.as_mut().poll_close(cx).is_pending());
    assert!(stream.try_get_ref().is_none());

    // `poll_flush` finishes the in-flight `Shutdown` first, then flushes.
    block_on(stream.flush()).unwrap();
    assert!(stream.get_ref().closed);
    assert_eq!(stream.get_ref().flushes, 1);
}

#[test]
fn async_compat_multi_waker_and_cross_wake() {
    #[derive(Default)]
    struct ManualFlushWriter {
        gate: Rc<RefCell<Option<Waker>>>,
        ready: Rc<RefCell<bool>>,
    }

    impl AsyncWrite for ManualFlushWriter {
        async fn write<T: IoBuf>(&mut self, buf: T) -> BufResult<usize, T> {
            BufResult(Ok(buf.as_init().len()), buf)
        }

        async fn flush(&mut self) -> io::Result<()> {
            poll_fn(|cx| {
                if *self.ready.borrow() {
                    Poll::Ready(Ok(()))
                } else {
                    *self.gate.borrow_mut() = Some(cx.waker().clone());
                    Poll::Pending
                }
            })
            .await
        }

        async fn shutdown(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let gate = Rc::new(RefCell::new(None));
    let ready = Rc::new(RefCell::new(false));
    let mut stream = pin!(AsyncWriteStream::new(ManualFlushWriter {
        gate: Rc::clone(&gate),
        ready: Rc::clone(&ready),
    }));

    let (count_flush, waker_flush) = CountWaker::pair();
    let (count_write, waker_write) = CountWaker::pair();

    assert!(
        stream
            .as_mut()
            .poll_flush(&mut Context::from_waker(&waker_flush))
            .is_pending()
    );
    assert!(
        stream
            .as_mut()
            .poll_write(&mut Context::from_waker(&waker_write), b"abc")
            .is_pending()
    );

    // Driver notification wakes both registered wakers through `WakerArray`.
    gate.borrow_mut().take().unwrap().wake();
    assert_eq!(count_flush.count(), 1);
    assert_eq!(count_write.count(), 1);

    // Re-register both slots, then mark ready without firing `gate` to verify
    // sibling cross-wake when `poll_write` consumes the completion.
    assert!(
        stream
            .as_mut()
            .poll_flush(&mut Context::from_waker(&waker_flush))
            .is_pending()
    );
    assert!(
        stream
            .as_mut()
            .poll_write(&mut Context::from_waker(&waker_write), b"abc")
            .is_pending()
    );
    *ready.borrow_mut() = true;
    assert!(matches!(
        stream
            .as_mut()
            .poll_write(&mut Context::from_waker(&waker_write), b"abc"),
        Poll::Ready(Ok(3))
    ));
    assert_eq!(count_flush.count(), 2);
}

#[test]
fn async_compat_cancel_in_flight_and_recover_inner() {
    struct ForeverPendingReader(u32);

    impl AsyncRead for ForeverPendingReader {
        async fn read<B: IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
            pending::<()>().await;
            BufResult(Ok(0), buf)
        }
    }

    let mut stream = AsyncStream::new((ForeverPendingReader(42), Vec::<u8>::from(*b"ok")));
    let cx = &mut Context::from_waker(Waker::noop());
    let mut buf = [0u8; 4];

    assert!(Pin::new(&mut stream).poll_read(cx, &mut buf).is_pending());

    // Combined accessors report `None`, while the idle write half remains
    // accessible via `write_half()` / `write_half_mut()`.
    assert!(stream.try_get_ref().is_none());
    assert!(stream.try_get_mut().is_none());
    assert!(stream.read_half().try_get_ref().is_none());
    assert_eq!(stream.write_half().get_ref(), b"ok");
    stream.write_half_mut().get_mut().push(b'!');

    // `into_inner` cancels the pending read future and returns both halves.
    let (reader, writer) = stream.into_inner();
    assert_eq!(reader.0, 42);
    assert_eq!(writer, b"ok!");
}

#[test]
#[should_panic(expected = "inner stream has an I/O operation in flight")]
fn async_compat_get_ref_panics_while_in_flight() {
    struct ForeverPendingReader;

    impl AsyncRead for ForeverPendingReader {
        async fn read<B: IoBufMut>(&mut self, buf: B) -> BufResult<usize, B> {
            pending::<()>().await;
            BufResult(Ok(0), buf)
        }
    }

    let mut stream = AsyncReadStream::new(ForeverPendingReader);
    let cx = &mut Context::from_waker(Waker::noop());
    let mut buf = [0u8; 4];
    assert!(Pin::new(&mut stream).poll_read(cx, &mut buf).is_pending());
    let _ = stream.get_ref();
}

#[test]
fn async_compat_recovers_after_inner_panic() {
    struct PanicOnceReader(u32);

    impl AsyncRead for PanicOnceReader {
        async fn read<B: IoBufMut>(&mut self, _buf: B) -> BufResult<usize, B> {
            panic!("read boom");
        }
    }

    struct PanicOnceFlushWriter {
        written: Vec<u8>,
        panic_next_flush: bool,
    }

    impl AsyncWrite for PanicOnceFlushWriter {
        async fn write<T: IoBuf>(&mut self, buf: T) -> BufResult<usize, T> {
            self.written.extend_from_slice(buf.as_init());
            BufResult(Ok(buf.as_init().len()), buf)
        }

        async fn flush(&mut self) -> io::Result<()> {
            assert!(
                !std::mem::replace(&mut self.panic_next_flush, false),
                "flush boom"
            );
            Ok(())
        }

        async fn shutdown(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut read_stream = AsyncReadStream::new(PanicOnceReader(7));
    let mut buf = [0u8; 2];
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _ = block_on(read_stream.read_exact(&mut buf));
        }))
        .is_err()
    );
    assert_eq!(read_stream.get_ref().0, 7);
    assert_eq!(read_stream.into_inner().0, 7);

    let mut write_stream = AsyncWriteStream::new(PanicOnceFlushWriter {
        written: Vec::new(),
        panic_next_flush: true,
    });
    block_on(write_stream.write_all(b"hi")).unwrap();
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _ = block_on(write_stream.flush());
        }))
        .is_err()
    );
    assert!(write_stream.try_get_ref().is_some());
    block_on(async {
        write_stream.write_all(b"!").await.unwrap();
        write_stream.flush().await.unwrap();
    });
    assert_eq!(write_stream.into_inner().written, b"hi!");
}

#[test]
fn async_compat_zero_capacity_and_zero_limit() {
    block_on(async {
        let mut reader = AsyncReadStream::with_capacity(0, &b"hi"[..]);
        let mut out = Vec::new();
        reader.read_to_end(&mut out).await.unwrap();
        assert_eq!(out, b"hi");

        let mut zero_limit = AsyncStream::with_limits(0, 0, (&b"hi"[..], Vec::<u8>::new()));
        let mut buf = [0u8; 2];
        let read_err = zero_limit.read(&mut buf).await.unwrap_err();
        assert_eq!(read_err.kind(), io::ErrorKind::OutOfMemory);
        let write_err = zero_limit.write(b"a").await.unwrap_err();
        assert_eq!(write_err.kind(), io::ErrorKind::WriteZero);

        let mut capped = AsyncStream::with_limits(100, 4, (&b"abcdef"[..], Vec::<u8>::new()));
        let slice = capped.fill_buf().await.unwrap();
        assert_eq!(slice, b"abcd");
    })
}

#[test]
fn async_compat_read_across_pending() {
    block_on(async {
        let mut stream =
            AsyncReadStream::with_capacity(4, YieldingReader::new(b"hello world!", 3, 2));

        let mut first = [0u8; 5];
        stream.read_exact(&mut first).await.unwrap();
        assert_eq!(&first, b"hello");

        let buf = stream.fill_buf().await.unwrap();
        let consumed = buf.len().min(2);
        let mut combined = buf[..consumed].to_vec();
        Pin::new(&mut stream).consume(consumed);

        let mut uninit = [MaybeUninit::uninit(); 16];
        let n = poll_fn(|cx| Pin::new(&mut stream).poll_read_uninit(cx, &mut uninit))
            .await
            .unwrap();
        // SAFETY: `poll_read_uninit` initialized the first `n` bytes.
        combined.extend_from_slice(unsafe { uninit[..n].assume_init_ref() });

        stream.read_to_end(&mut combined).await.unwrap();
        assert_eq!(combined, b" world!");
        assert_eq!(stream.into_inner().reads, 5);
    })
}

#[test]
fn async_compat_duplex_stream() {
    block_on(async {
        // `(R, W)` implements `Splittable`.
        let mut stream = AsyncStream::with_limits(
            8,
            32,
            (YieldingReader::new(b"ping", 2, 1), YieldingWriter::new(1)),
        );

        let mut incoming = [0u8; 4];
        stream.read_exact(&mut incoming).await.unwrap();
        assert_eq!(&incoming, b"ping");

        stream.write_all(b"pong!").await.unwrap();
        stream.close().await.unwrap();

        let (reader, writer) = stream.into_inner();
        assert_eq!(reader.reads, 2);
        assert_eq!(writer.written, b"pong!");
        assert!(writer.closed);
    })
}
