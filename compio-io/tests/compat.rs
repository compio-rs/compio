use std::{
    future::poll_fn,
    io::{self, Cursor, Read},
    mem,
    pin::{Pin, pin},
    task::{Context, Poll, Waker},
};

use compio_buf::{BufResult, IoBuf};
use compio_io::{
    AsyncWrite,
    compat::{AsyncReadStream, AsyncWriteStream, SyncStream},
};
use futures_executor::block_on;
use futures_util::{AsyncBufReadExt, AsyncReadExt, AsyncWrite as _, AsyncWriteExt};

#[test]
fn async_compat_read() {
    block_on(async {
        let src = &[1u8, 1, 4, 5, 1, 4, 1, 9, 1, 9, 8, 1, 0][..];
        let stream = AsyncReadStream::new(src);
        let mut stream = std::pin::pin!(stream);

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
        let mut stream = std::pin::pin!(stream);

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
        let mut stream = std::pin::pin!(stream);

        let len = stream.write(&[1, 1, 4, 5, 1, 4]).await.unwrap();
        stream.flush().await.unwrap();

        assert_eq!(len, 6);
        assert_eq!(stream.get_ref().position(), 6);
        assert_eq!(stream.get_ref().get_ref(), &[1, 1, 4, 5, 1, 4, 0, 0, 0, 0]);

        let dst = Cursor::new([0u8; 10]);
        let stream = AsyncWriteStream::with_capacity(10, dst);
        let mut stream = std::pin::pin!(stream);

        let len = stream
            .write(&[1, 1, 4, 5, 1, 4, 1, 9, 1, 9, 8, 1, 0])
            .await
            .unwrap();
        assert_eq!(len, 13);

        let err = stream.flush().await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::WriteZero);
    })
}

#[test]
fn async_compat_flush_fail() {
    block_on(async {
        let dst = Cursor::new([0u8; 10]);
        let stream = AsyncWriteStream::new(dst);
        let mut stream = std::pin::pin!(stream);
        let len = stream
            .write(&[1, 1, 4, 5, 1, 4, 1, 9, 1, 9, 8, 1, 0])
            .await
            .unwrap();
        assert_eq!(len, 13);
        let err = stream.flush().await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::WriteZero);
    })
}

#[test]
fn sync_stream_into_parts_keeps_unread_buffer() {
    let mut stream = SyncStream::new(Cursor::new(b"hello".to_vec()));
    let mut buf = [0; 2];

    Read::read(&mut stream, &mut buf).unwrap_err();
    futures_executor::block_on(stream.fill_read_buf()).unwrap();
    assert_eq!(Read::read(&mut stream, &mut buf).unwrap(), 2);
    assert_eq!(&buf, b"he");

    let (_, remaining) = stream.into_parts();
    assert_eq!(remaining, b"llo");
}

#[derive(Debug, Default)]
struct YieldingFlushWriter {
    written: Vec<u8>,
    flushes: usize,
    fail_second_flush: bool,
    closed: bool,
}

impl AsyncWrite for YieldingFlushWriter {
    async fn write<T: IoBuf>(&mut self, buf: T) -> BufResult<usize, T> {
        let bytes = buf.as_init();
        self.written.extend_from_slice(bytes);
        BufResult(Ok(bytes.len()), buf)
    }

    async fn flush(&mut self) -> io::Result<()> {
        let mut yielded = false;
        poll_fn(|cx| {
            if mem::replace(&mut yielded, true) {
                Poll::Ready(())
            } else {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        })
        .await;
        self.flushes += 1;
        if self.fail_second_flush && self.flushes == 2 {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "second flush failed",
            ));
        }
        Ok(())
    }

    async fn shutdown(&mut self) -> io::Result<()> {
        self.closed = true;
        Ok(())
    }
}

fn buffer_during_pending_flush(mut stream: Pin<&mut AsyncWriteStream<YieldingFlushWriter>>) {
    let cx = &mut Context::from_waker(Waker::noop());
    assert!(matches!(
        stream.as_mut().poll_write(cx, b"hello"),
        Poll::Ready(Ok(5))
    ));
    assert!(stream.as_mut().poll_flush(cx).is_pending());
    assert!(matches!(
        stream.as_mut().poll_write(cx, b" world"),
        Poll::Ready(Ok(6))
    ));
}

#[test]
fn async_compat_flush_drains_writes_during_pending_flush() {
    let mut stream = pin!(AsyncWriteStream::new(YieldingFlushWriter::default()));
    buffer_during_pending_flush(stream.as_mut());

    block_on(stream.flush()).unwrap();
    assert_eq!(stream.get_ref().written, b"hello world");
    assert_eq!(stream.get_ref().flushes, 2);
}

#[test]
fn async_compat_close_drains_writes_during_pending_flush() {
    let mut stream = pin!(AsyncWriteStream::new(YieldingFlushWriter::default()));
    buffer_during_pending_flush(stream.as_mut());

    block_on(stream.close()).unwrap();
    assert_eq!(stream.get_ref().written, b"hello world");
    assert_eq!(stream.get_ref().flushes, 2);
    assert!(stream.get_ref().closed);
}

#[test]
fn async_compat_flush_propagates_second_iteration_error() {
    let mut stream = pin!(AsyncWriteStream::new(YieldingFlushWriter {
        fail_second_flush: true,
        ..YieldingFlushWriter::default()
    }));
    buffer_during_pending_flush(stream.as_mut());

    let err = block_on(stream.flush()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(stream.get_ref().written, b"hello world");
}

#[test]
fn async_compat_flush_drains_trailing_write_after_auto_flush() {
    block_on(async {
        let mut stream = pin!(AsyncWriteStream::with_capacity(
            8,
            YieldingFlushWriter::default()
        ));
        stream.write_all(b"hello!").await.unwrap();
        stream.write_all(b" world").await.unwrap();
        stream.flush().await.unwrap();
        assert_eq!(stream.get_ref().written, b"hello! world");
        assert_eq!(stream.get_ref().flushes, 2);
    })
}

#[test]
fn sync_stream_debug_while_read_in_flight() {
    use std::{
        future::pending,
        pin::pin,
        task::{Context, Poll, Waker},
    };

    use compio_buf::{BufResult, IoBufMut};
    use compio_io::AsyncRead;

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
