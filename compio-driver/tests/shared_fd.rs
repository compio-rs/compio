use std::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

use compio_driver::SharedFd;

#[test]
fn take_after_cancelled_take() {
    let mut cx = Context::from_waker(Waker::noop());
    let fd = SharedFd::new(std::fs::File::open("Cargo.toml").unwrap());
    let other = fd.clone();

    {
        let cancelled = pin!(fd.clone().take());
        assert!(cancelled.poll(&mut cx).is_pending());
    }

    let mut take = pin!(fd.take());
    assert!(take.as_mut().poll(&mut cx).is_pending());
    drop(other);
    assert!(matches!(take.poll(&mut cx), Poll::Ready(Some(_))));
}
