use std::{
    cell::RefCell,
    collections::VecDeque,
    io,
    os::fd::BorrowedFd,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, ready},
};

use compio_buf::BufResult;
use compio_driver::{
    AsFd, BufferPool, ErrorExt, Key, Proactor, PushEntry, SharedFd,
    op::{Interest, PollOnce},
};
use futures_util::Stream;
use synchrony::unsync::event::EventListener;

use crate::{
    CancelToken, Runtime,
    future::{Ext, poll_buffer, poll_task, submit_raw},
};

/// A stream that receives batches into a user-space buffer pool without
/// waiting, and waits for the fd to become readable when nothing is ready.
///
/// Created with [`Runtime::recv_batch`]. When the pool has no buffer, it waits
/// for one to be returned. Releasing the pool ends a wait. Items received but
/// not yet yielded are dropped with the stream.
pub struct RecvBatch<S: AsFd, T, F> {
    driver: Rc<RefCell<Proactor>>,
    fd: SharedFd<S>,
    pool: BufferPool,
    recv: F,
    ready: VecDeque<T>,
    /// An error to yield after `ready`
    error: Option<io::Error>,
    waiting: bool,
    wait: Option<Key<PollOnce<SharedFd<S>>>>,
    /// The pool had no buffer when it had returned this many.
    exhausted: Option<u64>,
    listen: Option<EventListener>,
    /// How many items to ask `recv` for, twice what the last call got
    batch: usize,
    /// The last call got fewer than it tried, so nothing is ready.
    drained: bool,
}

impl<S: AsFd, T, F> Unpin for RecvBatch<S, T, F> {}

impl Runtime {
    /// Receive with `recv` from `fd` into `pool` as a stream.
    ///
    /// `recv` appends up to the given number of items that are ready to the
    /// queue without waiting, and returns how many it tried to receive, or
    /// [`WouldBlock`] if nothing is ready. Appending fewer than it tried means
    /// nothing more is ready, and the stream waits for the fd before calling
    /// it again. An error returned with items appended is yielded after them.
    ///
    /// [`WouldBlock`]: io::ErrorKind::WouldBlock
    pub fn recv_batch<S, T, F>(
        &self,
        fd: SharedFd<S>,
        pool: BufferPool,
        recv: F,
    ) -> RecvBatch<S, T, F>
    where
        S: AsFd + 'static,
        F: FnMut(BorrowedFd<'_>, &BufferPool, usize, &mut VecDeque<T>) -> io::Result<usize>,
    {
        RecvBatch {
            driver: self.driver.clone(),
            fd,
            pool,
            recv,
            ready: VecDeque::new(),
            error: None,
            waiting: false,
            wait: None,
            exhausted: None,
            listen: None,
            batch: usize::MAX,
            drained: false,
        }
    }
}

impl<S: AsFd + 'static, T, F> RecvBatch<S, T, F> {
    /// Wait for the fd to become readable.
    fn poll_wait(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let key = match self.wait.take() {
            Some(key) => key,
            None => {
                let op = PollOnce::new(self.fd.clone(), Interest::Readable);
                let extra = Ext::with(|ext| ext.extra(|| self.driver.borrow().default_extra()));
                let entry = submit_raw(&mut self.driver.borrow_mut(), op, extra);
                match entry {
                    PushEntry::Pending(key) => {
                        // Registering borrows the driver itself.
                        Ext::with(|ext| ext.register_cancel(&key));
                        self.driver.borrow_mut().cancel_on_release(&self.pool, &key);
                        key
                    }
                    PushEntry::Ready(BufResult(res, _)) => return Poll::Ready(res.map(|_| ())),
                }
            }
        };
        let entry = poll_task(&mut self.driver.borrow_mut(), cx.waker(), key);
        match entry {
            PushEntry::Pending(key) => {
                self.wait = Some(key);
                Poll::Pending
            }
            PushEntry::Ready(BufResult(res, _)) => Poll::Ready(res.map(|_| ())),
        }
    }
}

impl<S, T, F> Stream for RecvBatch<S, T, F>
where
    S: AsFd + 'static,
    F: FnMut(BorrowedFd<'_>, &BufferPool, usize, &mut VecDeque<T>) -> io::Result<usize>,
{
    type Item = io::Result<T>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if let Some(item) = this.ready.pop_front() {
                return Poll::Ready(Some(Ok(item)));
            }
            if let Some(e) = this.error.take() {
                return Poll::Ready(Some(Err(e)));
            }
            if Ext::with(|ext| ext.cancel().is_some_and(CancelToken::is_cancelled)) {
                return Poll::Ready(None);
            }
            if this.waiting {
                let res = ready!(this.poll_wait(cx));
                this.waiting = false;
                // A released pool is reported by receiving below, and a
                // cancelled token above.
                if let Err(e) = res
                    && !this.pool.is_released()
                    && !e.is_cancelled()
                {
                    return Poll::Ready(Some(Err(e)));
                }
                continue;
            }
            if let Some(since) = this.exhausted {
                ready!(poll_buffer(&this.pool, since, &mut this.listen, cx));
                this.exhausted = None;
                continue;
            }
            if this.drained {
                this.drained = false;
                // Receiving reports a released pool, which has no wait to
                // cancel.
                this.waiting = !this.pool.is_released();
                continue;
            }
            let since = this.pool.returned();
            let before = this.ready.len();
            match (this.recv)(this.fd.as_fd(), &this.pool, this.batch, &mut this.ready) {
                Ok(tried) => {
                    let got = this.ready.len() - before;
                    this.drained = got < tried;
                    this.batch = (got * 2).max(1);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => this.waiting = true,
                Err(e) if e.is_buffer_exhausted() => this.exhausted = Some(since),
                Err(e) => this.error = Some(e),
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.ready.len(), None)
    }
}

impl<S: AsFd, T, F> Drop for RecvBatch<S, T, F> {
    fn drop(&mut self) {
        if let Some(key) = self.wait.take() {
            self.driver.borrow_mut().cancel(key);
        }
    }
}
