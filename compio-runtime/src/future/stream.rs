use std::{
    cell::RefCell,
    io,
    marker::PhantomData,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll},
};

use compio_buf::{BufResult, SetLenExt};
use compio_driver::{
    BufferPool, BufferRef, ErrorExt, Extra, Key, OpCode, Proactor, PushEntry, TakeBuffer,
    op::{RecvFromMultiResult, RecvMsgMultiResult},
};
use futures_util::{Stream, StreamExt, stream::FusedStream};
use synchrony::unsync::event::EventListener;

use crate::{
    CancelToken,
    future::{Ext, poll_buffer, poll_task_with_extra, submit_raw},
};

pin_project_lite::pin_project! {
    /// Returned [`Stream`] for [`Runtime::submit_multi`].
    ///
    /// When this is dropped and the operation hasn't finished yet, it will try to
    /// cancel the operation.
    pub struct SubmitMulti<T: OpCode> {
        driver: Rc<RefCell<Proactor>>,
        state: Option<State<T>>,
        // Releasing this pool cancels the operation.
        pool: Option<BufferPool>,
    }

    impl<T: OpCode> PinnedDrop for SubmitMulti<T> {
        fn drop(this: Pin<&mut Self>) {
            let this = this.project();
            if let Some(State::Submitted { key }) = this.state.take() {
                this.driver.borrow_mut().cancel(key);
            }
        }
    }
}

enum State<T: OpCode> {
    Idle { op: T },
    Submitted { key: Key<T> },
    Finished { op: T },
}

impl<T: OpCode> State<T> {
    fn submitted(key: Key<T>) -> Self {
        State::Submitted { key }
    }
}

impl<T: OpCode> SubmitMulti<T> {
    pub(crate) fn new(driver: Rc<RefCell<Proactor>>, op: T) -> Self {
        SubmitMulti {
            driver,
            state: Some(State::Idle { op }),
            pool: None,
        }
    }

    /// Try to take the inner op from the stream.
    ///
    /// Returns `Ok(T)` if the stream:
    ///
    /// - has not been polled yet, or
    /// - is finished and the op is returned by the driver
    ///
    /// Returns `Err(Self)` if it's still running.
    pub fn try_take(mut self) -> Result<T, Self> {
        match self.state.take() {
            Some(State::Finished { op }) | Some(State::Idle { op }) => Ok(op),
            state => {
                debug_assert!(state.is_some());
                self.state = state;
                Err(self)
            }
        }
    }
}

impl<T: OpCode + 'static> Stream for SubmitMulti<T> {
    type Item = BufResult<usize, Extra>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.project();

        loop {
            match this.state.take().expect("State error, this is a bug") {
                State::Idle { op } => {
                    let extra = Ext::with(|ext| ext.extra(|| this.driver.borrow().default_extra()));
                    let entry = submit_raw(&mut this.driver.borrow_mut(), op, extra);
                    match entry {
                        PushEntry::Pending(key) => {
                            Ext::with(|ext| ext.register_cancel(&key));
                            if let Some(pool) = this.pool {
                                this.driver.borrow_mut().cancel_on_release(pool, &key);
                            }

                            *this.state = Some(State::submitted(key))
                        }
                        PushEntry::Ready(BufResult(res, op)) => {
                            *this.state = Some(State::Finished { op });
                            let extra = this.driver.borrow().default_extra();

                            return Poll::Ready(Some(BufResult(res, extra)));
                        }
                    }
                }

                State::Submitted { key } => {
                    let mut driver = this.driver.borrow_mut();
                    if let Some(res) = driver.pop_multishot(&key) {
                        *this.state = Some(State::submitted(key));

                        return Poll::Ready(Some(res));
                    }

                    match poll_task_with_extra(&mut driver, cx.waker(), key) {
                        PushEntry::Pending(key) => {
                            *this.state = Some(State::submitted(key));

                            return Poll::Pending;
                        }
                        PushEntry::Ready((BufResult(res, op), extra)) => {
                            *this.state = Some(State::Finished { op });

                            return Poll::Ready(Some(BufResult(res, extra)));
                        }
                    }
                }

                State::Finished { op } => {
                    *this.state = Some(State::Finished { op });

                    return Poll::Ready(None);
                }
            }
        }
    }
}

impl<T: OpCode + 'static> FusedStream for SubmitMulti<T> {
    fn is_terminated(&self) -> bool {
        matches!(self.state, None | Some(State::Finished { .. }))
    }
}

impl<T: OpCode + TakeBuffer + 'static> SubmitMulti<T>
where
    <T as TakeBuffer>::Buffer: HandleBufferRef<Param = ()>,
{
    /// Convert this stream into one that iterates the buffers from the results.
    pub fn into_managed(self, buffer_pool: BufferPool) -> SubmitMultiManaged<T, T::Buffer> {
        SubmitMultiManaged::new(self, buffer_pool, ())
    }
}

impl<T: OpCode + TakeBuffer + 'static> SubmitMulti<T>
where
    <T as TakeBuffer>::Buffer: HandleBufferRef,
{
    /// Convert this stream into one that iterates the buffers from the results,
    /// with a param to construct the result item.
    pub fn into_managed_with(
        self,
        buffer_pool: BufferPool,
        param: <<T as TakeBuffer>::Buffer as HandleBufferRef>::Param,
    ) -> SubmitMultiManaged<T, T::Buffer> {
        SubmitMultiManaged::new(self, buffer_pool, param)
    }
}

/// A wrapper around [`SubmitMulti`] that iterates the buffers from the results.
pub struct SubmitMultiManaged<T: OpCode, B = BufferRef>
where
    B: HandleBufferRef + 'static,
{
    inner: Option<SubmitMulti<T>>,
    buffer_pool: BufferPool,
    param: <B as HandleBufferRef>::Param,
    _p: PhantomData<&'static B>,
}

impl<T: OpCode, B: HandleBufferRef + 'static> SubmitMultiManaged<T, B> {
    fn new(
        mut stream: SubmitMulti<T>,
        buffer_pool: BufferPool,
        param: <B as HandleBufferRef>::Param,
    ) -> Self {
        stream.pool = Some(buffer_pool.clone());
        Self {
            inner: Some(stream),
            buffer_pool,
            param,
            _p: PhantomData,
        }
    }
}

impl<T: OpCode + TakeBuffer<Buffer = B> + 'static, B: HandleBufferRef> Stream
    for SubmitMultiManaged<T, B>
{
    type Item = io::Result<Option<B>>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(inner) = self.inner.as_mut() {
            let buffer = match std::task::ready!(inner.poll_next_unpin(cx)) {
                Some(BufResult(res, extra)) => {
                    if inner.is_terminated() {
                        let mut b = self
                            .inner
                            .take()
                            .and_then(|s| s.try_take().ok())
                            .and_then(|op| op.take_buffer());
                        let res = res?;
                        if let Some(ref mut b) = b {
                            unsafe { b.advance_to(res) }
                        }
                        b
                    } else {
                        let b = self.buffer_pool.take(extra.buffer_id()?)?;
                        let res = res?;
                        if let Some(mut b) = b {
                            unsafe {
                                SetLenExt::advance_to(&mut b, res);
                                Some(B::from_buffer_ref(b, self.param))
                            }
                        } else {
                            None
                        }
                    }
                }
                None => self
                    .inner
                    .take()
                    .and_then(|s| s.try_take().ok())
                    .and_then(|op| op.take_buffer()),
            };
            Poll::Ready(Some(Ok(buffer)))
        } else {
            Poll::Ready(None)
        }
    }
}

impl<T: OpCode + TakeBuffer<Buffer = B> + 'static, B: HandleBufferRef> FusedStream
    for SubmitMultiManaged<T, B>
{
    fn is_terminated(&self) -> bool {
        self.inner.as_ref().is_none_or(|s| s.is_terminated())
    }
}

mod private {
    use super::*;

    pub trait Sealed {}

    impl Sealed for BufferRef {}
    impl Sealed for RecvFromMultiResult {}
    impl Sealed for RecvMsgMultiResult {}
}

#[doc(hidden)]
pub trait HandleBufferRef: private::Sealed {
    type Param: Copy + Unpin;

    unsafe fn from_buffer_ref(buffer: BufferRef, param: Self::Param) -> Self;

    unsafe fn advance_to(&mut self, len: usize);

    fn is_empty(&self) -> bool;
}

impl HandleBufferRef for BufferRef {
    type Param = ();

    unsafe fn from_buffer_ref(buffer: BufferRef, _: Self::Param) -> Self {
        buffer
    }

    unsafe fn advance_to(&mut self, len: usize) {
        unsafe { SetLenExt::advance_to(self, len) }
    }

    fn is_empty(&self) -> bool {
        // A fallback buffer pool takes the buffer before the operation, so it
        // can return an empty buffer when EOF is reached.
        <[u8]>::is_empty(self)
    }
}

impl HandleBufferRef for RecvFromMultiResult {
    type Param = ();

    unsafe fn from_buffer_ref(buffer: BufferRef, _: Self::Param) -> Self {
        unsafe { RecvFromMultiResult::new(buffer) }
    }

    unsafe fn advance_to(&mut self, _: usize) {}

    fn is_empty(&self) -> bool {
        false
    }
}

impl HandleBufferRef for RecvMsgMultiResult {
    type Param = usize;

    unsafe fn from_buffer_ref(buffer: BufferRef, clen: usize) -> Self {
        unsafe { RecvMsgMultiResult::new(buffer, clen) }
    }

    unsafe fn advance_to(&mut self, _: usize) {}

    fn is_empty(&self) -> bool {
        false
    }
}

/// Creates managed multishot submissions for [`SubmitMultiStream`].
///
/// [`SubmitMultiStream`] calls [`create`](Self::create) again when the previous
/// submission ends before EOF.
///
/// By default, this trait is implemented for closures
/// `FnMut() -> std::io::Result<SubmitMultiManaged<T, B>>`.
pub trait SubmitMultiFactory {
    /// The [`OpCode`] type.
    type Op: OpCode + TakeBuffer<Buffer = Self::Buffer> + 'static;

    /// The buffer returned by the OpCode.
    ///
    /// This can be [`BufferRef`], [`RecvFromMultiResult`] or
    /// [`RecvMsgMultiResult`].
    type Buffer: HandleBufferRef + 'static;

    /// Creates a new managed multishot submission.
    fn create(&mut self) -> io::Result<SubmitMultiManaged<Self::Op, Self::Buffer>>;
}

impl<F, T, B> SubmitMultiFactory for F
where
    F: FnMut() -> io::Result<SubmitMultiManaged<T, B>>,
    T: OpCode + TakeBuffer<Buffer = B> + 'static,
    B: HandleBufferRef + 'static,
{
    type Buffer = B;
    type Op = T;

    fn create(&mut self) -> io::Result<SubmitMultiManaged<Self::Op, Self::Buffer>> {
        (self)()
    }
}

/// A wrapper around [`SubmitMultiManaged`] that submits operations
/// automatically until the stream is finished.
///
/// When the buffer pool has no available buffer, it waits for one to be
/// returned before submitting again, or for the scoped cancel token. Before
/// its first operation, it takes the pool to be
/// [`Runtime::current_buffer_pool`]. A buffer held by the task polling the
/// stream counts as unavailable, so holding all of them stalls the stream.
///
/// [`Runtime::current_buffer_pool`]: crate::Runtime::current_buffer_pool
pub struct SubmitMultiStream<F: SubmitMultiFactory> {
    factory: F,
    op: Option<SubmitMultiManaged<F::Op, F::Buffer>>,
    /// The pool of the latest operation, and its returned count before that
    /// operation was submitted
    returned: Option<(BufferPool, u64)>,
    exhausted: bool,
    listen: Option<EventListener>,
}

impl<F: SubmitMultiFactory> SubmitMultiStream<F> {
    /// Creates a new [`SubmitMultiStream`] with `factory`.
    pub fn new(factory: F) -> Self {
        Self {
            factory,
            op: None,
            returned: None,
            exhausted: false,
            listen: None,
        }
    }
}

impl<F> Stream for SubmitMultiStream<F>
where
    F: SubmitMultiFactory + Unpin,
{
    type Item = io::Result<F::Buffer>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        loop {
            if this.exhausted {
                if let Some((pool, since)) = &this.returned {
                    std::task::ready!(poll_buffer(pool, *since, &mut this.listen, cx));
                }
                this.exhausted = false;
            }
            match &mut this.op {
                Some(op) => match std::task::ready!(Pin::new(op).poll_next(cx)) {
                    Some(Ok(Some(buffer))) => {
                        if buffer.is_empty() {
                            break Poll::Ready(None);
                        } else {
                            break Poll::Ready(Some(Ok(buffer)));
                        }
                    }
                    Some(Ok(None)) => break Poll::Ready(None),
                    Some(Err(e)) if e.is_buffer_exhausted() => {
                        this.op = None;
                        this.exhausted = true;
                    }
                    // A cancelled token ends the stream below.
                    Some(Err(e))
                        if e.is_cancelled()
                            && Ext::with(|ext| {
                                ext.cancel().is_some_and(CancelToken::is_cancelled)
                            }) =>
                    {
                        this.op = None
                    }
                    Some(Err(e)) => break Poll::Ready(Some(Err(e))),
                    None => this.op = None,
                },
                None if Ext::with(|ext| ext.cancel().is_some_and(CancelToken::is_cancelled)) => {
                    break Poll::Ready(None);
                }
                None => {
                    match this.factory.create() {
                        Ok(op) => {
                            let pool = op.buffer_pool.clone();
                            let since = pool.returned();
                            this.returned = Some((pool, since));
                            this.op = Some(op);
                        }
                        Err(e) if e.is_buffer_exhausted() => {
                            // Nothing ran since the failure, so counting from
                            // now misses no return.
                            let pool = match this.returned.take() {
                                Some((pool, _)) => pool,
                                None => match crate::Runtime::with_current(|rt| {
                                    rt.current_buffer_pool()
                                }) {
                                    Ok(pool) => pool,
                                    Err(_) => break Poll::Ready(Some(Err(e))),
                                },
                            };
                            let since = pool.returned();
                            this.returned = Some((pool, since));
                            this.exhausted = true;
                        }
                        Err(e) => break Poll::Ready(Some(Err(e))),
                    }
                }
            }
        }
    }
}
