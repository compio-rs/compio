use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

use crate::Runtime;

/// Yields execution back to the compio runtime.
///
/// The first poll returns [`Poll::Pending`] and defers the wake until after the
/// runtime polls its I/O driver and processes any due timers.
///
/// # Panics
///
/// Panics if the returned future is first polled outside a compio [`Runtime`].
pub fn yield_now() -> YieldNow {
    YieldNow { yielded: false }
}

/// Future returned by [`yield_now`].
#[must_use = "Futures do nothing unless polled."]
#[derive(Debug)]
pub struct YieldNow {
    yielded: bool,
}

impl Future for YieldNow {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.yielded {
            return Poll::Ready(());
        }
        Runtime::with_current(|rt| {
            let waker = cx.waker().clone();
            rt.scheduler.deferred.borrow_mut().push(waker);
        });
        self.yielded = true;
        Poll::Pending
    }
}
