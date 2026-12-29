use std::{
    cell::RefCell,
    future,
    io::{self, Cursor},
    rc::Rc,
    sync::Arc,
};

use compio_buf::{
    BufResult, IntoInner, IoBuf, IoBufExt, IoBufMut, IoBufMutExt, IoVectoredBuf, SetLenExt,
};
use compio_driver::{BufferRef, FixedBuf, FixedPool, ProactorBuilder, op::ReturnFlags};
use compio_runtime::{
    Runtime,
    io::{
        AsyncReadFixed, AsyncReadFixedAt, AsyncReadManaged, AsyncReadManagedAt, AsyncReadMulti,
        AsyncReadMultiAt, AsyncWriteFixed, AsyncWriteFixedAt, AsyncWriteZerocopy,
        ancillary::{
            AsyncReadAncillaryManaged, AsyncReadAncillaryMulti, AsyncWriteAncillaryZerocopy,
        },
    },
};
use futures_util::{Stream, StreamExt, stream};

#[test]
fn writev_zerocopy_vec() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let mut dst = vec![7u8; 100];
        let BufResult(len, ready) = dst
            .write_zerocopy_vectored([vec![1, 1, 4], vec![5, 1, 4]])
            .await;

        assert_eq!(len.unwrap(), 6);
        assert_eq!(dst.len(), 106);
        assert_eq!(&dst[..100], [7; 100]);
        assert_eq!(&dst[100..], [1, 1, 4, 5, 1, 4]);
        let _bufs = ready.await;

        let mut boxed = Box::new(vec![1u8, 2]);
        let BufResult(len, ready) =
            AsyncWriteZerocopy::write_zerocopy(&mut &mut boxed, vec![3u8, 4]).await;
        assert_eq!(len.unwrap(), 2);
        assert_eq!(ready.await, vec![3, 4]);
        assert_eq!(*boxed, [1, 2, 3, 4]);
    });
}

struct MemFixed {
    data: RefCell<Vec<u8>>,
    fail: bool,
}

impl AsyncReadFixedAt for MemFixed {
    async fn read_fixed_at<B: FixedBuf + IoBufMut>(
        &self,
        mut buf: B,
        pos: u64,
    ) -> BufResult<usize, B> {
        if self.fail {
            return BufResult(Err(io::ErrorKind::InvalidInput.into()), buf);
        }
        let data = self.data.borrow();
        let pos = (pos as usize).min(data.len());
        let src = &data[pos..];
        let dst = unsafe { buf.as_uninit() };
        let n = src.len().min(dst.len());
        for (d, s) in dst.iter_mut().zip(src.iter()).take(n) {
            d.write(*s);
        }
        unsafe { buf.advance_to(n) };
        BufResult(Ok(n), buf)
    }
}

impl AsyncWriteFixedAt for MemFixed {
    async fn write_fixed_at<B: FixedBuf>(&mut self, buf: B, pos: u64) -> BufResult<usize, B> {
        if self.fail {
            return BufResult(Err(io::ErrorKind::InvalidInput.into()), buf);
        }
        let pos = pos as usize;
        let slice = buf.as_init();
        let mut data = self.data.borrow_mut();
        if data.len() < pos + slice.len() {
            data.resize(pos + slice.len(), 0);
        }
        data[pos..pos + slice.len()].copy_from_slice(slice);
        BufResult(Ok(slice.len()), buf)
    }
}

async fn read_any_fixed<R: AsyncReadFixed, B: FixedBuf + IoBufMut>(
    reader: &mut R,
    buf: B,
) -> BufResult<usize, B> {
    reader.read_fixed(buf).await
}

async fn write_any_fixed<W: AsyncWriteFixed, B: FixedBuf>(
    writer: &mut W,
    buf: B,
) -> BufResult<usize, B> {
    writer.write_fixed(buf).await
}

#[test]
fn fixed_traits_accept_any_fixed_buf_and_cursor() {
    let mut driver = ProactorBuilder::new()
        .fixed_pool(FixedPool::builder().count(2).buffer_len(16))
        .build()
        .unwrap();
    let mut buf = driver.try_fixed_buf().unwrap().unwrap();
    buf.extend_from_slice(b"ab").unwrap();

    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let mem = MemFixed {
            data: RefCell::new(b"0123456789".to_vec()),
            fail: false,
        };

        // Shared reference / Rc / Arc / Box forwarding for AsyncReadFixedAt
        let mem_ref = &mem;
        let (n, view) = mem_ref
            .read_fixed_at(buf.uninit().slice(..3), 3)
            .await
            .unwrap();
        assert_eq!(n, 3);
        let buf = view.into_inner().into_inner();
        assert_eq!(&*buf, b"ab345");

        let mut cursor = Cursor::new(mem);
        cursor.set_position(6);
        let (n, view) = write_any_fixed(&mut cursor, buf.slice(1..4)).await.unwrap();
        assert_eq!(n, 3);
        assert_eq!(cursor.position(), 9);
        assert_eq!(&*cursor.get_ref().data.borrow(), b"012345b349");

        cursor.set_position(5);
        let mut boxed_cursor = Box::new(cursor);
        let (n, buf) = read_any_fixed(&mut boxed_cursor, view.into_inner())
            .await
            .unwrap();
        assert_eq!(n, 5);
        assert_eq!(boxed_cursor.position(), 10);
        assert_eq!(&*buf, b"5b349");

        // Error preserves cursor position and returns buffer intact
        let mut failing = Cursor::new(MemFixed {
            data: RefCell::new(b"file".to_vec()),
            fail: true,
        });
        failing.set_position(2);
        let BufResult(err, view) = failing.read_fixed(buf.uninit()).await;
        assert_eq!(err.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert_eq!(failing.position(), 2);
        let buf = view.into_inner();
        let BufResult(err, view) = failing.write_fixed(buf.slice(1..3)).await;
        assert_eq!(err.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert_eq!(failing.position(), 2);
        assert_eq!(&*view, b"b3");

        // Rc and Arc impls for AsyncReadFixedAt
        let rc = Rc::new(MemFixed {
            data: RefCell::new(b"hello".to_vec()),
            fail: false,
        });
        let (n, buf) = rc.read_fixed_at(view.into_inner(), 1).await.unwrap();
        assert_eq!(n, 4);
        assert_eq!(&*buf, b"ello9");

        #[allow(clippy::arc_with_non_send_sync)]
        let arc = Arc::new(MemFixed {
            data: RefCell::new(b"world".to_vec()),
            fail: false,
        });
        let (n, buf) = arc.read_fixed_at(buf, 2).await.unwrap();
        assert_eq!(n, 3);
        assert_eq!(&*buf, b"rldo9");
    });
}

#[cfg(all(unix, feature = "async-fd"))]
#[test]
fn fixed_fd_rejects_foreign_views_before_io() {
    use std::{io::Write, os::unix::net::UnixStream};

    use compio_runtime::fd::AsyncFd;

    let mut builder = Runtime::builder();
    builder.fixed_pool(FixedPool::builder().count(1).buffer_len(16));
    let owner = builder.build().unwrap();
    let mut buf = owner.try_fixed_buf().unwrap().unwrap();
    buf.extend_from_slice(b"abc").unwrap();

    let (mut left, right) = UnixStream::pair().unwrap();
    left.set_nonblocking(true).unwrap();
    right.set_nonblocking(true).unwrap();
    left.write_all(b"123").unwrap();

    let other = builder.build().unwrap();
    let view = other.block_on(async {
        let local = other.fixed_buf().await.unwrap();
        assert_eq!(local.index(), buf.index());
        let mut fd = AsyncFd::new(right).unwrap();
        let BufResult(err, view) = fd.read_fixed(buf.uninit()).await;
        assert_eq!(err.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        let BufResult(err, view) = (&fd).write_fixed(view.into_inner().slice(1..3)).await;
        assert_eq!(err.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert_eq!(&*view, b"bc");

        let (n, local) = (&fd).read_fixed(local).await.unwrap();
        assert_eq!(n, 3);
        assert_eq!(&*local, b"123");
        let (n, _) = fd.write_fixed(local).await.unwrap();
        assert_eq!(n, 3);
        view
    });

    owner.block_on(async {
        let mut fd = AsyncFd::new(left).unwrap();
        let (n, view) = fd.read_fixed(view).await.unwrap();
        assert_eq!(n, 2);
        assert_eq!(&*view.into_inner(), b"a12");
    });
}

struct DummyManaged;

impl AsyncReadManagedAt for DummyManaged {
    async fn read_managed_at(&self, _len: usize, _pos: u64) -> io::Result<Option<BufferRef>> {
        Ok(None)
    }
}

impl AsyncReadMultiAt for DummyManaged {
    fn read_multi_at(&self, _len: usize, _pos: u64) -> impl Stream<Item = io::Result<BufferRef>> {
        stream::empty()
    }
}

impl AsyncReadManaged for DummyManaged {
    async fn read_managed(&mut self, _len: usize) -> io::Result<Option<BufferRef>> {
        Ok(None)
    }
}

impl AsyncReadMulti for DummyManaged {
    fn read_multi(&mut self, _len: usize) -> impl Stream<Item = io::Result<BufferRef>> {
        stream::empty()
    }
}

impl AsyncReadAncillaryManaged for DummyManaged {
    async fn read_managed_with_ancillary<C: IoBufMut>(
        &mut self,
        _len: usize,
        _control: C,
    ) -> io::Result<Option<(BufferRef, C, ReturnFlags)>> {
        Ok(None)
    }
}

impl AsyncReadAncillaryMulti for DummyManaged {
    type Return = ();

    fn read_multi_with_ancillary(
        &mut self,
        _control_len: usize,
    ) -> impl Stream<Item = io::Result<Self::Return>> {
        stream::empty()
    }
}

impl AsyncWriteAncillaryZerocopy for DummyManaged {
    type BufferReadyFuture<T: IoBuf, C: IoBuf> = future::Ready<(T, C)>;
    type VectoredBufferReadyFuture<T: IoVectoredBuf, C: IoBuf> = future::Ready<(T, C)>;

    async fn write_zerocopy_with_ancillary<T: IoBuf, C: IoBuf>(
        &mut self,
        buf: T,
        control: C,
    ) -> BufResult<usize, Self::BufferReadyFuture<T, C>> {
        let len = buf.buf_len();
        BufResult(Ok(len), future::ready((buf, control)))
    }

    async fn write_zerocopy_vectored_with_ancillary<T: IoVectoredBuf, C: IoBuf>(
        &mut self,
        buf: T,
        control: C,
    ) -> BufResult<usize, Self::VectoredBufferReadyFuture<T, C>> {
        let len = buf.iter_slice().map(|b| b.buf_len()).sum();
        BufResult(Ok(len), future::ready((buf, control)))
    }
}

#[test]
fn managed_multi_and_ancillary_blanket_impls() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let mut cursor = Cursor::new(DummyManaged);
        assert!(cursor.read_managed(0).await.unwrap().is_none());

        let arc = Arc::new(DummyManaged);
        assert!(arc.read_managed_at(0, 0).await.unwrap().is_none());
        assert!(arc.read_multi_at(0, 0).next().await.is_none());

        let mut boxed = Box::new(DummyManaged);
        assert!(boxed.read_managed(0).await.unwrap().is_none());
        assert!(boxed.read_multi(0).next().await.is_none());
        assert!(
            boxed
                .read_managed_with_ancillary(0, Vec::new())
                .await
                .unwrap()
                .is_none()
        );
        assert!(boxed.read_multi_with_ancillary(0).next().await.is_none());

        let BufResult(res, ready) = AsyncWriteAncillaryZerocopy::write_zerocopy_with_ancillary(
            &mut &mut boxed,
            vec![1u8, 2],
            vec![3u8],
        )
        .await;
        assert_eq!(res.unwrap(), 2);
        assert_eq!(ready.await, (vec![1, 2], vec![3]));
    });
}

/// Tasks waiting on `AsyncFd` reads are dropped with the runtime, so the reads
/// must not keep the runtime alive.
#[cfg(all(unix, feature = "async-fd"))]
#[test]
fn async_fd_reads_dropped_with_runtime() {
    use std::{cell::Cell, os::unix::net::UnixStream};

    use compio_runtime::fd::AsyncFd;

    struct Sentinel(Rc<Cell<usize>>);

    impl Drop for Sentinel {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    let dropped = Rc::new(Cell::new(0));
    let (managed, _managed_peer) = UnixStream::pair().unwrap();
    let (multi, _multi_peer) = UnixStream::pair().unwrap();
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let sentinel = Sentinel(dropped.clone());
        compio_runtime::spawn(async move {
            let _sentinel = sentinel;
            let mut fd = AsyncFd::new(managed).unwrap();
            _ = fd.read_managed(0).await;
        })
        .detach();
        let sentinel = Sentinel(dropped.clone());
        compio_runtime::spawn(async move {
            let _sentinel = sentinel;
            let mut fd = AsyncFd::new(multi).unwrap();
            _ = std::pin::pin!(fd.read_multi(0)).next().await;
        })
        .detach();
        compio_runtime::yield_now().await;
    });
    assert_eq!(dropped.get(), 0);
    drop(rt);
    assert_eq!(dropped.get(), 2);
}
