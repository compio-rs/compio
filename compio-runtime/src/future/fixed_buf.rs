use std::{
    cell::RefCell,
    future::Future,
    io, mem,
    pin::Pin,
    rc::{Rc, Weak},
    task::{Context, Poll},
};

use compio_driver::{FixedBufWaiter, FixedRef, Proactor, PushEntry};
use futures_util::future::FusedFuture;

use super::ContextExt;

/// The future returned by [`crate::Runtime::fixed_buf`] and
/// [`crate::FixedRefExt::get`]. Dropping it cancels any pending wait.
#[derive(Debug)]
#[must_use = "futures do nothing unless polled"]
pub struct FixedBufFuture {
    driver: Weak<RefCell<Proactor>>,
    state: State,
}

#[derive(Debug)]
enum State {
    Idle,
    Waiting(FixedBufWaiter),
    Done,
}

impl FixedBufFuture {
    pub(crate) fn new(driver: &Rc<RefCell<Proactor>>) -> Self {
        Self {
            driver: Rc::downgrade(driver),
            state: State::Idle,
        }
    }
}

impl Future for FixedBufFuture {
    type Output = io::Result<FixedRef>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let waker = cx.get_waker();
        let entry = match mem::replace(&mut self.state, State::Done) {
            State::Idle => {
                let driver = self.driver.upgrade().ok_or(io::ErrorKind::NotFound)?;
                FixedBufWaiter::checkout(driver.borrow_mut(), waker)?
            }
            State::Waiting(waiter) => waiter.poll(waker)?,
            State::Done => panic!("FixedBufFuture polled after completion"),
        };
        match entry {
            PushEntry::Ready(buf) => Poll::Ready(Ok(buf)),
            PushEntry::Pending(waiter) => {
                self.state = State::Waiting(waiter);
                Poll::Pending
            }
        }
    }
}

impl FusedFuture for FixedBufFuture {
    fn is_terminated(&self) -> bool {
        matches!(self.state, State::Done)
    }
}
