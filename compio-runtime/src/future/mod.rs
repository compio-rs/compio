use std::task::{Context, Poll, Waker};

use compio_buf::BufResult;
use compio_driver::{BufferPool, Extra, Key, OpCode, Proactor, PushEntry};
use compio_log::instrument;
use futures_util::FutureExt as _;
use synchrony::unsync::event::EventListener;

fn poll_task<T: OpCode>(
    driver: &mut Proactor,
    waker: &Waker,
    key: Key<T>,
) -> PushEntry<Key<T>, BufResult<usize, T>> {
    instrument!(compio_log::Level::DEBUG, "poll_task", ?key);
    driver.pop(key).map_pending(|k| {
        driver.update_waker(&k, waker);
        k
    })
}

fn poll_task_with_extra<T: OpCode>(
    driver: &mut Proactor,
    waker: &Waker,
    key: Key<T>,
) -> PushEntry<Key<T>, (BufResult<usize, T>, Extra)> {
    instrument!(compio_log::Level::DEBUG, "poll_task_with_extra", ?key);
    driver.pop_with_extra(key).map_pending(|k| {
        driver.update_waker(&k, waker);
        k
    })
}

fn submit_raw<T: OpCode + 'static>(
    driver: &mut Proactor,
    op: T,
    extra: Option<Extra>,
) -> PushEntry<Key<T>, BufResult<usize, T>> {
    match extra {
        Some(e) => driver.push_with_extra(op, e),
        None => driver.push(op),
    }
}

/// Wait for a buffer returned to `pool` after `since`, or for the scoped token
/// to be cancelled.
fn poll_buffer(
    pool: &BufferPool,
    since: u64,
    listen: &mut Option<EventListener>,
    cx: &mut Context<'_>,
) -> Poll<()> {
    if let Some(token) = Ext::with(|ext| ext.cancel().cloned())
        && (token.is_cancelled()
            || listen
                .get_or_insert_with(|| token.listen())
                .poll_unpin(cx)
                .is_ready())
    {
        *listen = None;
        return Poll::Ready(());
    }
    let res = pool.poll_returned(since, cx);
    if res.is_ready() {
        *listen = None;
    }
    res
}

#[cfg(unix)]
mod batch;
mod combinator;
mod fixed_buf;
#[allow(clippy::module_inception)]
mod future;
mod stream;
mod yield_now;

#[cfg(unix)]
pub use batch::*;
pub use combinator::*;
pub use fixed_buf::FixedBufFuture;
pub use future::*;
pub use stream::*;
pub use yield_now::*;
