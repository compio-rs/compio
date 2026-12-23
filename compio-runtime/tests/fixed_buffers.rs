use std::{io::ErrorKind, pin::pin};

use compio_buf::{IoBufExt, IoBufMutExt};
use compio_runtime::{FixedPool, Runtime, fixed_buf, register_pool, try_fixed_buf};
use futures_util::{FutureExt, StreamExt, future::FusedFuture, stream::FuturesUnordered};

#[test]
fn runtime_handles_share_the_registered_pool() {
    let rt = Runtime::new().unwrap();
    let handle = rt.clone();
    assert_eq!(rt.try_fixed_buf().unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(
        rt.fixed_buf().now_or_never().unwrap().unwrap_err().kind(),
        ErrorKind::NotFound
    );

    let pool = FixedPool::builder()
        .count(1)
        .buffer_len(64)
        .build()
        .unwrap();
    rt.enter(|| register_pool(pool)).unwrap();
    let mut buf = handle.try_fixed_buf().unwrap().unwrap();
    buf.extend_from_slice(b"held").unwrap();
    assert!(rt.enter(try_fixed_buf).unwrap().is_none());

    drop(rt);
    drop(buf);
    let mut buf = handle.enter(try_fixed_buf).unwrap().unwrap();
    assert!(buf.is_empty());
    assert_eq!(buf.buf_capacity(), 64);
}

#[test]
fn configured_pool_reserves_registration_before_first_use() {
    let rt = Runtime::builder()
        .fixed_pool(FixedPool::builder().count(0))
        .build()
        .unwrap();
    let pool = FixedPool::builder().count(1).build().unwrap();
    assert_eq!(
        rt.register_pool(pool).unwrap_err().kind(),
        ErrorKind::ResourceBusy
    );
    assert_eq!(
        rt.try_fixed_buf().unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(
        rt.fixed_buf().now_or_never().unwrap().unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
}

#[test]
fn returned_slots_and_shutdown_wake_pending_waiters() {
    let rt = Runtime::builder()
        .fixed_pool(FixedPool::builder().count(2))
        .build()
        .unwrap();
    let a = rt.try_fixed_buf().unwrap().unwrap();
    let b = rt.try_fixed_buf().unwrap().unwrap();

    let mut waits = FuturesUnordered::new();
    for _ in 0..4 {
        waits.push(rt.fixed_buf());
    }
    assert!(waits.next().now_or_never().is_none());
    drop((a, b));
    let mut next = || {
        waits
            .next()
            .now_or_never()
            .flatten()
            .expect("a waiter must have been woken")
    };
    let a = next().unwrap();
    let b = next().unwrap();
    assert_ne!(a.index(), b.index());

    let mut unpolled = pin!(rt.enter(fixed_buf));
    drop(rt);
    assert!(!unpolled.is_terminated());
    let err = unpolled.as_mut().now_or_never().unwrap().unwrap_err();
    assert_eq!(err.kind(), ErrorKind::NotFound);
    assert!(unpolled.is_terminated());
    for _ in 0..2 {
        assert_eq!(next().unwrap_err().kind(), ErrorKind::NotFound);
    }
}

#[test]
fn cancelling_a_notified_waiter_passes_the_slot_to_the_next_task() {
    let rt = Runtime::builder()
        .fixed_pool(FixedPool::builder().count(1))
        .build()
        .unwrap();
    let mut buf = rt.block_on(rt.fixed_buf()).unwrap();
    buf.extend_from_slice(b"held").unwrap();
    let view = buf.slice(1..);
    rt.enter(|| {
        let task = {
            let mut first = pin!(rt.fixed_buf());
            assert!(first.as_mut().now_or_never().is_none());
            let task = rt.spawn(fixed_buf());
            rt.run();
            drop(view);
            task
        };
        rt.run();
        let buf = task
            .now_or_never()
            .expect("second waiter was not woken")
            .unwrap()
            .unwrap();
        assert!(buf.is_empty());
        assert!(try_fixed_buf().unwrap().is_none());
    });
}

#[test]
fn cloning_a_waker_can_reenter_checkout_and_return_a_slot() {
    use std::{
        cell::Cell,
        ptr,
        task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
    };

    use compio_runtime::FixedRef;

    thread_local! {
        static HELD: Cell<Option<FixedRef>> = const { Cell::new(None) };
        static WOKEN: Cell<bool> = const { Cell::new(false) };
    }

    fn clone(data: *const ()) -> RawWaker {
        if let Some(buf) = HELD.take() {
            assert!(try_fixed_buf().unwrap().is_none());
            drop(buf);
        }
        RawWaker::new(data, &VTABLE)
    }

    fn wake(_: *const ()) {
        WOKEN.set(true);
    }

    fn release(_: *const ()) {
        let _ = Runtime::try_with_current(|rt| rt.try_fixed_buf().unwrap());
    }

    static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake, release);

    let rt = Runtime::builder()
        .fixed_pool(FixedPool::builder().count(1))
        .build()
        .unwrap();
    rt.enter(|| {
        let held = try_fixed_buf().unwrap().unwrap();
        // SAFETY: The callbacks ignore the data pointer and only access
        // thread-local state.
        let waker = unsafe { Waker::new(ptr::null(), &VTABLE) };
        let mut cx = Context::from_waker(&waker);
        let mut first = pin!(rt.fixed_buf());
        assert!(first.as_mut().poll(&mut cx).is_pending());

        HELD.set(Some(held));
        let mut wait = pin!(rt.fixed_buf());
        let Poll::Ready(buf) = wait.as_mut().poll(&mut cx) else {
            panic!("the waker clone returned the only slot");
        };
        assert!(
            WOKEN.take(),
            "returning the slot must wake the first waiter"
        );
        assert_eq!(buf.unwrap().index(), 0);
    });
}

#[test]
fn waiter_rechecks_after_an_immediate_checkout() {
    let rt = Runtime::builder()
        .fixed_pool(FixedPool::builder().count(1))
        .build()
        .unwrap();
    let held = rt.try_fixed_buf().unwrap().unwrap();
    let mut wait = pin!(rt.fixed_buf());
    assert!(wait.as_mut().now_or_never().is_none());
    drop(held);
    let held = rt.try_fixed_buf().unwrap().unwrap();
    assert!(wait.as_mut().now_or_never().is_none());
    assert!(!wait.is_terminated());
    drop(held);
    assert_eq!(wait.as_mut().now_or_never().unwrap().unwrap().index(), 0);
    assert!(wait.is_terminated());
}
