use std::{
    cell::Cell,
    fmt::{self, Debug},
    io,
    mem::{self, MaybeUninit},
    ops::{Deref, DerefMut},
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker, ready},
};

use futures_util::FutureExt;
use pin_project_lite::pin_project;

use super::waker_array::WakerArrayRef;
use crate::{
    AsyncRead, AsyncWrite, PinBoxFuture,
    compat::{SyncStream, SyncStreamReadHalf, SyncStreamWriteHalf},
    util::{DEFAULT_BUF_SIZE, Splittable},
};

const STREAM_IN_FLIGHT: &str = "inner stream has an I/O operation in flight";

pin_project! {
    /// A stream wrapper for [`futures_util::io`] traits.
    pub struct AsyncStream<S: Splittable> {
        #[pin]
        read_inner: AsyncReadStream<S::ReadHalf>,
        #[pin]
        write_inner: AsyncWriteStream<S::WriteHalf>,
    }
}

impl<S: Splittable> AsyncStream<S> {
    /// Create [`AsyncStream`] with the stream and default buffer size.
    pub fn new(stream: S) -> Self {
        Self::new_impl(SyncStream::new(stream))
    }

    /// Create [`AsyncStream`] with the stream and buffer size.
    pub fn with_capacity(cap: usize, stream: S) -> Self {
        Self::new_impl(SyncStream::with_capacity(cap, stream))
    }

    /// Create [`AsyncStream`] with the stream, buffer capacity and max buffer
    /// size.
    pub fn with_limits(cap: usize, max_buffer_size: usize, stream: S) -> Self {
        Self::new_impl(SyncStream::with_limits(cap, max_buffer_size, stream))
    }

    fn new_impl(inner: SyncStream<S>) -> Self {
        let (read_inner, write_inner) = inner.split();
        Self {
            read_inner: AsyncReadStream::new_impl(read_inner),
            write_inner: AsyncWriteStream::new_impl(write_inner),
        }
    }

    /// Returns a reference to the read half wrapper.
    pub fn read_half(&self) -> &AsyncReadStream<S::ReadHalf> {
        &self.read_inner
    }

    /// Returns a mutable reference to the read half wrapper.
    pub fn read_half_mut(&mut self) -> &mut AsyncReadStream<S::ReadHalf> {
        &mut self.read_inner
    }

    /// Returns a reference to the write half wrapper.
    pub fn write_half(&self) -> &AsyncWriteStream<S::WriteHalf> {
        &self.write_inner
    }

    /// Returns a mutable reference to the write half wrapper.
    pub fn write_half_mut(&mut self) -> &mut AsyncWriteStream<S::WriteHalf> {
        &mut self.write_inner
    }

    /// Returns references to the inner stream halves, or `None` if an I/O
    /// operation is currently in flight on either half.
    pub fn try_get_ref(&self) -> Option<(&S::ReadHalf, &S::WriteHalf)> {
        Some((
            self.read_inner.try_get_ref()?,
            self.write_inner.try_get_ref()?,
        ))
    }

    /// Get the reference of the inner stream.
    ///
    /// # Panics
    ///
    /// Panics if an I/O operation is currently in flight on either half
    /// (including when a poll future was dropped before completion).
    #[track_caller]
    pub fn get_ref(&self) -> (&S::ReadHalf, &S::WriteHalf) {
        (self.read_inner.get_ref(), self.write_inner.get_ref())
    }

    /// Returns mutable references to the underlying stream halves, or `None` if
    /// an I/O operation is currently in flight on either half.
    pub fn try_get_mut(&mut self) -> Option<(&mut S::ReadHalf, &mut S::WriteHalf)> {
        Some((
            self.read_inner.try_get_mut()?,
            self.write_inner.try_get_mut()?,
        ))
    }

    /// Returns a mutable reference to the underlying stream.
    ///
    /// # Panics
    ///
    /// Panics if an I/O operation is currently in flight on either half
    /// (including when a poll future was dropped before completion).
    #[track_caller]
    pub fn get_mut(&mut self) -> (&mut S::ReadHalf, &mut S::WriteHalf) {
        (self.read_inner.get_mut(), self.write_inner.get_mut())
    }

    /// Consumes the [`AsyncStream`], cancelling any in-flight I/O operations
    /// and returning the underlying stream halves.
    ///
    /// Any unread or unflushed buffered data is discarded.
    pub fn into_inner(self) -> (S::ReadHalf, S::WriteHalf) {
        (self.read_inner.into_inner(), self.write_inner.into_inner())
    }
}

/// A read stream wrapper for [`futures_util::io`].
///
/// It doesn't support write and shutdown operations, making looser
/// requirements on the inner stream.
pub struct AsyncReadStream<S> {
    state: State<SyncStreamReadHalf<S>>,
    read_waker: Option<Waker>,
    read_uninit_waker: Option<Waker>,
    read_buf_waker: Option<Waker>,
}

impl<S> AsyncReadStream<S> {
    /// Create [`AsyncReadStream`] with the stream and default buffer size.
    pub fn new(stream: S) -> Self {
        Self::with_capacity(DEFAULT_BUF_SIZE, stream)
    }

    /// Create [`AsyncReadStream`] with the stream and buffer size.
    pub fn with_capacity(cap: usize, stream: S) -> Self {
        Self::new_impl(SyncStreamReadHalf::with_limits(
            cap,
            super::DEFAULT_MAX_BUFFER,
            stream,
        ))
    }

    fn new_impl(inner: SyncStreamReadHalf<S>) -> Self {
        Self {
            state: State::new(inner),
            read_waker: None,
            read_uninit_waker: None,
            read_buf_waker: None,
        }
    }

    /// Returns a reference to the inner stream, or `None` if a read operation
    /// is currently in flight.
    pub fn try_get_ref(&self) -> Option<&S> {
        Some(self.state.try_get_ref()?.get_ref())
    }

    /// Get the reference of the inner stream.
    ///
    /// # Panics
    ///
    /// Panics if a read operation is currently in flight (including when a
    /// read future was dropped before completion).
    #[track_caller]
    pub fn get_ref(&self) -> &S {
        self.state.get_ref().get_ref()
    }

    /// Returns a mutable reference to the underlying stream, or `None` if a
    /// read operation is currently in flight.
    pub fn try_get_mut(&mut self) -> Option<&mut S> {
        Some(self.state.try_get_mut()?.get_mut())
    }

    /// Returns a mutable reference to the underlying stream.
    ///
    /// # Panics
    ///
    /// Panics if a read operation is currently in flight (including when a
    /// read future was dropped before completion).
    #[track_caller]
    pub fn get_mut(&mut self) -> &mut S {
        self.state.get_mut().get_mut()
    }

    /// Consumes the [`AsyncReadStream`], cancelling any in-flight read
    /// operation and returning the underlying stream.
    ///
    /// Any unread buffered data is discarded.
    pub fn into_inner(self) -> S {
        self.state.into_inner().into_inner()
    }
}

/// A write stream wrapper for [`futures_util::io`].
///
/// It doesn't support read operations, making looser requirements on the inner
/// stream.
pub struct AsyncWriteStream<S> {
    state: State<SyncStreamWriteHalf<S>, WriteOp>,
    write_waker: Option<Waker>,
    flush_waker: Option<Waker>,
    close_waker: Option<Waker>,
    closed: bool,
}

impl<S> AsyncWriteStream<S> {
    /// Create [`AsyncWriteStream`] with the stream and default buffer size.
    pub fn new(stream: S) -> Self {
        Self::with_capacity(DEFAULT_BUF_SIZE, stream)
    }

    /// Create [`AsyncWriteStream`] with the stream and buffer size.
    pub fn with_capacity(cap: usize, stream: S) -> Self {
        Self::new_impl(SyncStreamWriteHalf::with_limits(
            cap,
            super::DEFAULT_MAX_BUFFER,
            stream,
        ))
    }

    fn new_impl(inner: SyncStreamWriteHalf<S>) -> Self {
        Self {
            state: State::new(inner),
            write_waker: None,
            flush_waker: None,
            close_waker: None,
            closed: false,
        }
    }

    /// Returns a reference to the inner stream, or `None` if a flush or
    /// shutdown operation is currently in flight.
    pub fn try_get_ref(&self) -> Option<&S> {
        Some(self.state.try_get_ref()?.get_ref())
    }

    /// Get the reference of the inner stream.
    ///
    /// # Panics
    ///
    /// Panics if a flush or shutdown operation is currently in flight
    /// (including when a flush or close future was dropped before completion).
    #[track_caller]
    pub fn get_ref(&self) -> &S {
        self.state.get_ref().get_ref()
    }

    /// Returns a mutable reference to the underlying stream, or `None` if a
    /// flush or shutdown operation is currently in flight.
    pub fn try_get_mut(&mut self) -> Option<&mut S> {
        Some(self.state.try_get_mut()?.get_mut())
    }

    /// Returns a mutable reference to the underlying stream.
    ///
    /// # Panics
    ///
    /// Panics if a flush or shutdown operation is currently in flight
    /// (including when a flush or close future was dropped before completion).
    #[track_caller]
    pub fn get_mut(&mut self) -> &mut S {
        self.state.get_mut().get_mut()
    }

    /// Consumes the [`AsyncWriteStream`], cancelling any in-flight flush or
    /// shutdown operation and returning the underlying stream.
    ///
    /// Any unflushed buffered data is discarded.
    pub fn into_inner(self) -> S {
        self.state.into_inner().into_inner()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteOp {
    Flush,
    Shutdown,
}

struct SlotGuard<T> {
    inner: Option<T>,
    slot: Rc<Cell<Option<T>>>,
}

impl<T> Deref for SlotGuard<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.inner
            .as_ref()
            .expect("SlotGuard holds inner until drop")
    }
}

impl<T> DerefMut for SlotGuard<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.inner
            .as_mut()
            .expect("SlotGuard holds inner until drop")
    }
}

impl<T> Drop for SlotGuard<T> {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.take() {
            self.slot.set(Some(inner));
        }
    }
}

enum Phase<T, K> {
    Idle(T),
    InFlight(K, PinBoxFuture<io::Result<()>>),
    Empty,
}

struct State<T, K = ()> {
    phase: Phase<T, K>,
    slot: Option<Rc<Cell<Option<T>>>>,
}

impl<T, K: Copy> State<T, K> {
    fn new(inner: T) -> Self {
        Self {
            phase: Phase::Idle(inner),
            slot: None,
        }
    }

    fn is_idle(&self) -> bool {
        matches!(self.phase, Phase::Idle(_))
    }

    fn kind(&self) -> Option<K> {
        match &self.phase {
            Phase::InFlight(kind, _) => Some(*kind),
            Phase::Idle(_) | Phase::Empty => None,
        }
    }

    fn try_get_ref(&self) -> Option<&T> {
        match &self.phase {
            Phase::Idle(inner) => Some(inner),
            Phase::InFlight(..) | Phase::Empty => None,
        }
    }

    #[track_caller]
    fn get_ref(&self) -> &T {
        self.try_get_ref().expect(STREAM_IN_FLIGHT)
    }

    fn try_get_mut(&mut self) -> Option<&mut T> {
        match &mut self.phase {
            Phase::Idle(inner) => Some(inner),
            Phase::InFlight(..) | Phase::Empty => None,
        }
    }

    #[track_caller]
    fn get_mut(&mut self) -> &mut T {
        self.try_get_mut().expect(STREAM_IN_FLIGHT)
    }

    fn into_inner(self) -> T {
        match self.phase {
            Phase::Idle(inner) => inner,
            Phase::InFlight(_, fut) => {
                drop(fut);
                self.slot
                    .expect("slot initialized before InFlight")
                    .take()
                    .expect("SlotGuard deposits inner on drop")
            }
            Phase::Empty => unreachable!("transient empty state"),
        }
    }

    fn start<F, Fut>(&mut self, kind: K, f: F)
    where
        T: 'static,
        F: FnOnce(SlotGuard<T>) -> Fut,
        Fut: Future<Output = io::Result<()>> + 'static,
    {
        let Phase::Idle(inner) = mem::replace(&mut self.phase, Phase::Empty) else {
            unreachable!("cannot start I/O while another operation is in flight");
        };
        let slot = self.slot.get_or_insert_with(|| Rc::new(Cell::new(None)));
        let guard = SlotGuard {
            inner: Some(inner),
            slot: Rc::clone(slot),
        };
        self.phase = Phase::InFlight(kind, Box::pin(f(guard)));
    }

    fn finish_in_flight(&mut self) {
        if !matches!(self.phase, Phase::InFlight(..)) {
            return;
        }
        let Phase::InFlight(_, fut) = mem::replace(&mut self.phase, Phase::Empty) else {
            unreachable!("checked InFlight above");
        };
        drop(fut);
        let inner = self
            .slot
            .as_ref()
            .expect("slot initialized before InFlight")
            .take()
            .expect("SlotGuard deposits inner on drop");
        self.phase = Phase::Idle(inner);
    }

    fn poll_idle(
        &mut self,
        current_waker: &Waker,
        current_slot: &mut Option<Waker>,
        other_slots: [&mut Option<Waker>; 2],
        on_ready: impl FnOnce(K, &io::Result<()>),
    ) -> Poll<io::Result<&mut T>> {
        struct UnwindGuard<'a, T, K: Copy> {
            state: &'a mut State<T, K>,
            current_slot: &'a mut Option<Waker>,
            other_slots: [&'a mut Option<Waker>; 2],
        }

        impl<T, K: Copy> Drop for UnwindGuard<'_, T, K> {
            fn drop(&mut self) {
                self.state.finish_in_flight();
                self.current_slot.take();
                self.other_slots[0].take();
                self.other_slots[1].take();
            }
        }

        if let Phase::InFlight(kind, _) = &self.phase {
            let kind = *kind;
            let [other_0, other_1] = other_slots;
            let res = {
                let guard = UnwindGuard {
                    state: self,
                    current_slot,
                    other_slots: [&mut *other_0, &mut *other_1],
                };
                let wakers = [
                    Some(current_waker),
                    guard.other_slots[0].as_ref(),
                    guard.other_slots[1].as_ref(),
                ];
                let Phase::InFlight(_, fut) = &mut guard.state.phase else {
                    unreachable!("checked InFlight above");
                };
                let poll_res = WakerArrayRef::new(wakers)
                    .with(|waker| fut.poll_unpin(&mut Context::from_waker(waker)));
                mem::forget(guard);
                match poll_res {
                    Poll::Ready(res) => res,
                    Poll::Pending => {
                        replace_waker(current_slot, current_waker);
                        return Poll::Pending;
                    }
                }
            };
            self.finish_in_flight();
            current_slot.take();
            let others = [other_0.take(), other_1.take()];
            on_ready(kind, &res);
            for waker in others.into_iter().flatten() {
                waker.wake();
            }
            res?;
        }
        Poll::Ready(Ok(self.get_mut()))
    }
}

fn replace_waker(waker_slot: &mut Option<Waker>, waker: &Waker) {
    if !waker_slot.as_ref().is_some_and(|w| w.will_wake(waker)) {
        waker_slot.replace(waker.clone());
    }
}

#[derive(Clone, Copy)]
enum ReadSlot {
    Read,
    ReadUninit,
    FillBuf,
}

#[derive(Clone, Copy)]
enum WriteSlot {
    Write,
    Flush,
    Close,
}

impl<S: Splittable + 'static> futures_util::AsyncRead for AsyncStream<S>
where
    S::ReadHalf: AsyncRead + Unpin,
{
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        self.project().read_inner.poll_read(cx, buf)
    }
}

impl<S: Splittable + 'static> AsyncStream<S>
where
    S::ReadHalf: AsyncRead + Unpin,
{
    /// Attempt to read from the `AsyncRead` into `buf`.
    ///
    /// On success, returns `Poll::Ready(Ok(num_bytes_read))`.
    pub fn poll_read_uninit(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [MaybeUninit<u8>],
    ) -> Poll<io::Result<usize>> {
        self.project().read_inner.poll_read_uninit(cx, buf)
    }
}

impl<S: Splittable + 'static> futures_util::AsyncBufRead for AsyncStream<S>
where
    S::ReadHalf: AsyncRead + Unpin,
{
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        self.project().read_inner.poll_fill_buf(cx)
    }

    #[track_caller]
    fn consume(self: Pin<&mut Self>, amt: usize) {
        self.project().read_inner.consume(amt)
    }
}

impl<S: AsyncRead + Unpin + 'static> AsyncReadStream<S> {
    /// Attempt to read from the `AsyncRead` into `buf`.
    ///
    /// On success, returns `Poll::Ready(Ok(num_bytes_read))`.
    pub fn poll_read_uninit(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [MaybeUninit<u8>],
    ) -> Poll<io::Result<usize>> {
        self.get_mut()
            .poll_read_with(cx.waker(), ReadSlot::ReadUninit, |inner| {
                inner.read_buf_uninit(buf)
            })
    }

    fn start_read(&mut self) {
        self.state.start((), |mut inner| async move {
            inner.fill_read_buf().await.map(|_| ())
        });
    }

    fn poll_idle(
        &mut self,
        waker: &Waker,
        slot: ReadSlot,
    ) -> Poll<io::Result<&mut SyncStreamReadHalf<S>>> {
        let Self {
            state,
            read_waker,
            read_uninit_waker,
            read_buf_waker,
        } = self;
        let (current, others) = match slot {
            ReadSlot::Read => (read_waker, [read_uninit_waker, read_buf_waker]),
            ReadSlot::ReadUninit => (read_uninit_waker, [read_waker, read_buf_waker]),
            ReadSlot::FillBuf => (read_buf_waker, [read_waker, read_uninit_waker]),
        };
        state.poll_idle(waker, current, others, |(), _| {})
    }

    fn poll_read_with(
        &mut self,
        waker: &Waker,
        slot: ReadSlot,
        mut op: impl FnMut(&mut SyncStreamReadHalf<S>) -> io::Result<usize>,
    ) -> Poll<io::Result<usize>> {
        loop {
            let inner = ready!(self.poll_idle(waker, slot))?;
            match op(inner) {
                Ok(n) => return Poll::Ready(Ok(n)),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.start_read(),
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }

    fn poll_fill_buf_impl(&mut self, waker: &Waker) -> Poll<io::Result<()>> {
        loop {
            let inner = ready!(self.poll_idle(waker, ReadSlot::FillBuf))?;
            match io::BufRead::fill_buf(inner) {
                Ok(_) => return Poll::Ready(Ok(())),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.start_read(),
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }
}

impl<S: AsyncRead + Unpin + 'static> futures_util::AsyncRead for AsyncReadStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        self.get_mut()
            .poll_read_with(cx.waker(), ReadSlot::Read, |inner| {
                io::Read::read(inner, buf)
            })
    }
}

impl<S: AsyncRead + Unpin + 'static> futures_util::AsyncBufRead for AsyncReadStream<S> {
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        let this = self.get_mut();
        ready!(this.poll_fill_buf_impl(cx.waker()))?;
        Poll::Ready(io::BufRead::fill_buf(this.state.get_mut()))
    }

    #[track_caller]
    fn consume(self: Pin<&mut Self>, amt: usize) {
        io::BufRead::consume(self.get_mut().state.get_mut(), amt);
    }
}

impl<S: Splittable + 'static> futures_util::AsyncWrite for AsyncStream<S>
where
    S::WriteHalf: AsyncWrite + Unpin,
{
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.project().write_inner.poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.project().write_inner.poll_flush(cx)
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.project().write_inner.poll_close(cx)
    }
}

impl<S: AsyncWrite + Unpin + 'static> AsyncWriteStream<S> {
    fn start_flush(&mut self) {
        self.state.start(WriteOp::Flush, |mut inner| async move {
            inner.flush_write_buf().await.map(|_| ())
        });
    }

    fn start_shutdown(&mut self) {
        self.state.start(WriteOp::Shutdown, |mut inner| async move {
            inner.get_mut().shutdown().await
        });
    }

    fn poll_idle(
        &mut self,
        waker: &Waker,
        slot: WriteSlot,
    ) -> Poll<io::Result<&mut SyncStreamWriteHalf<S>>> {
        let Self {
            state,
            write_waker,
            flush_waker,
            close_waker,
            closed,
        } = self;
        let (current, others) = match slot {
            WriteSlot::Write => (write_waker, [flush_waker, close_waker]),
            WriteSlot::Flush => (flush_waker, [write_waker, close_waker]),
            WriteSlot::Close => (close_waker, [write_waker, flush_waker]),
        };
        state.poll_idle(waker, current, others, |op, res| {
            if op == WriteOp::Shutdown && res.is_ok() {
                *closed = true;
            }
        })
    }

    fn poll_write_impl(&mut self, waker: &Waker, buf: &[u8]) -> Poll<io::Result<usize>> {
        loop {
            let inner = ready!(self.poll_idle(waker, WriteSlot::Write))?;
            match io::Write::write(inner, buf) {
                Ok(n) => return Poll::Ready(Ok(n)),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.start_flush(),
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }

    fn poll_flush_impl(&mut self, waker: &Waker) -> Poll<io::Result<()>> {
        if self.state.kind() == Some(WriteOp::Shutdown) {
            ready!(self.poll_idle(waker, WriteSlot::Flush))?;
        }
        if self.state.is_idle() {
            self.start_flush();
        }
        ready!(self.poll_idle(waker, WriteSlot::Flush))?;
        Poll::Ready(Ok(()))
    }

    fn poll_close_impl(&mut self, waker: &Waker) -> Poll<io::Result<()>> {
        loop {
            let inner = ready!(self.poll_idle(waker, WriteSlot::Close))?;
            if inner.has_pending_write() {
                self.start_flush();
            } else if self.closed {
                return Poll::Ready(Ok(()));
            } else {
                self.start_shutdown();
            }
        }
    }
}

impl<S: AsyncWrite + Unpin + 'static> futures_util::AsyncWrite for AsyncWriteStream<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.get_mut().poll_write_impl(cx.waker(), buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut().poll_flush_impl(cx.waker())
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut().poll_close_impl(cx.waker())
    }
}

impl<S: Splittable> Debug for AsyncStream<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AsyncStream").finish_non_exhaustive()
    }
}

impl<S> Debug for AsyncReadStream<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AsyncReadStream").finish_non_exhaustive()
    }
}

impl<S> Debug for AsyncWriteStream<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AsyncWriteStream").finish_non_exhaustive()
    }
}

impl<S: Splittable> Splittable for AsyncStream<S> {
    type ReadHalf = AsyncReadStream<S::ReadHalf>;
    type WriteHalf = AsyncWriteStream<S::WriteHalf>;

    fn split(self) -> (Self::ReadHalf, Self::WriteHalf) {
        (self.read_inner, self.write_inner)
    }
}

#[cfg(test)]
mod test {
    use futures_executor::block_on;
    use futures_util::AsyncWriteExt;

    use super::AsyncWriteStream;

    #[test]
    fn close() {
        block_on(async {
            let mut stream = AsyncWriteStream::new(Vec::<u8>::new());
            let n = stream.write(b"hello").await.unwrap();
            assert_eq!(n, 5);
            stream.close().await.unwrap();
            assert_eq!(stream.get_ref(), b"hello");
        })
    }
}
