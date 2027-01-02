#![cfg(loom)]

use std::{
    future::{Future, poll_fn, ready},
    pin::Pin,
    task::{Context, Poll, Waker},
};

use compio_executor::Executor;
use loom::thread;

fn block_on<F: Future + 'static>(exe: &Executor, f: F) -> F::Output {
    let cx = &mut Context::from_waker(Waker::noop());
    let mut f = std::pin::pin!(f);
    loop {
        if let Poll::Ready(res) = f.as_mut().poll(cx) {
            return res;
        }
        exe.tick();
        thread::yield_now();
    }
}

struct Yield(bool);

impl Future for Yield {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

struct CrossThreadWake(bool);

impl Future for CrossThreadWake {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            let waker = cx.waker().clone();
            thread::spawn(move || waker.wake());
            Poll::Pending
        }
    }
}

async fn yield_now() {
    Yield(false).await
}

#[test]
fn test_spawn_and_run() {
    loom::model(|| {
        let exe = Executor::new();
        let handle = exe.spawn(async {
            yield_now().await;
            42usize
        });

        let res = block_on(&exe, handle);
        assert_eq!(res.unwrap(), 42);
    });
}

#[test]
fn test_concurrent_cancel_and_run() {
    loom::model(|| {
        let exe = Executor::new();

        let handle = exe.spawn(async {
            yield_now().await;
            42usize
        });

        let drop_thread = thread::spawn(move || {
            drop(handle);
        });

        // Keep ticking until there are no more tasks
        while exe.has_task() {
            exe.tick();
        }

        drop_thread.join().unwrap();
    });
}

#[test]
fn concurrent_detach_drops_result_before_last_waker() {
    use std::{cell::Cell, rc::Rc};

    use loom::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct Output(Arc<AtomicUsize>);

    impl Drop for Output {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    loom::model(|| {
        let exe = Executor::new();
        let drops = Arc::new(AtomicUsize::new(0));
        let count = drops.clone();
        let waker = Rc::new(Cell::new(None));
        let saved = waker.clone();
        let handle = exe.spawn(poll_fn(move |cx| {
            saved.set(Some(cx.waker().clone()));
            Poll::Ready(Output(count.clone()))
        }));

        let detach = thread::spawn(move || handle.detach());
        exe.tick();
        detach.join().unwrap();

        let last = waker.take().unwrap();
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        drop(last);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    });
}

#[test]
fn test_cross_thread_wake() {
    loom::model(|| {
        let exe = Executor::new();

        let handle = exe.spawn(CrossThreadWake(false));
        block_on(&exe, handle).unwrap();
    });
}

/// Regression test for <https://github.com/compio-rs/compio/issues/948>.
///
/// Exercises the real `Executor` / `Remote::schedule` path with two
/// concurrent cross-thread wakes. A message-pump task parks after each
/// wake; loom exhaustively checks that no interleaving strands the task
/// (W2's wake lost because W1 is still inside `finish_scheduling`).
#[test]
fn test_no_lost_cross_thread_wake() {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    loom::model(|| {
        let exe = Executor::new();
        let polls = Rc::new(Cell::new(0));
        let waker = Rc::new(RefCell::new(None));

        let handle = exe.spawn({
            let (polls, waker) = (polls.clone(), waker.clone());
            poll_fn(move |cx| {
                let n = polls.get() + 1;
                polls.set(n);
                *waker.borrow_mut() = Some(cx.waker().clone());
                if n >= 3 {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            })
        });

        exe.tick();
        assert_eq!(polls.get(), 1, "spawned task did not run on first tick");

        let w1: Waker = waker.borrow().clone().unwrap();
        let t1 = thread::spawn(move || w1.wake());

        loop {
            exe.tick();
            if polls.get() >= 2 {
                break;
            }
            thread::yield_now();
        }

        let w2: Waker = waker.borrow().clone().unwrap();
        let t2 = thread::spawn(move || w2.wake());
        t2.join().unwrap();
        t1.join().unwrap();

        for _ in 0..4 {
            exe.tick();
        }

        assert_eq!(
            polls.get(),
            3,
            "lost wake: both wake() calls returned, yet the task was never re-polled (parked \
             forever with a message pending)",
        );

        drop(handle);
    });
}

#[test]
fn test_clear_while_replacing_join_waker() {
    use std::{cell::Cell, rc::Rc, sync::Arc, task::Wake};

    struct Waiter(Waker);

    impl Wake for Waiter {
        fn wake(self: Arc<Self>) {
            self.0.wake_by_ref();
        }
    }

    loom::model(|| {
        let exe = Executor::new();
        let task_waker = Rc::new(Cell::new(None));
        let mut handle = exe.spawn({
            let task_waker = task_waker.clone();
            poll_fn(move |cx| {
                task_waker.set(Some(cx.waker().clone()));
                Poll::<()>::Pending
            })
        });
        exe.tick();

        let mut cx = Context::from_waker(Waker::noop());
        assert!(Pin::new(&mut handle).poll(&mut cx).is_pending());

        // The replacement points back to the task. Waiting for the final
        // task reference to drop it would leave both alive forever.
        let waiter = Arc::new(Waiter(task_waker.take().unwrap()));
        let weak = Arc::downgrade(&waiter);
        let joiner = thread::spawn(move || {
            let waker = Waker::from(waiter);
            let _ = Pin::new(&mut handle).poll(&mut Context::from_waker(&waker));
            handle
        });

        exe.clear();
        drop(joiner.join().unwrap());
        assert!(weak.upgrade().is_none(), "task retained its join waker");
    });
}

#[test]
fn test_join_while_complete() {
    for repoll in [false, true] {
        loom::model(move || {
            let exe = Executor::new();
            let mut handle = exe.spawn(ready(42));

            let joiner = thread::spawn(move || {
                let mut repoll = repoll;
                // Wait for a real wake after Pending. One extra wake exercises
                // registration with the same waker already in the slot.
                loom::future::block_on(poll_fn(|cx| {
                    let res = Pin::new(&mut handle).poll(cx);
                    if repoll && res.is_pending() {
                        repoll = false;
                        cx.waker().wake_by_ref();
                    }
                    res
                }))
            });

            exe.tick();
            assert_eq!(joiner.join().unwrap().unwrap(), 42);
        });
    }
}

#[test]
fn test_join_while_clear() {
    for repoll in [false, true] {
        loom::model(move || {
            let exe = Executor::new();
            let mut handle = exe.spawn(std::future::pending::<()>());

            let joiner = thread::spawn(move || {
                let mut repoll = repoll;
                // Wait for a real wake after Pending, which deadlocks if
                // `clear` loses it. One extra wake registers a waker a second
                // time.
                loom::future::block_on(poll_fn(|cx| {
                    let res = Pin::new(&mut handle).poll(cx);
                    if repoll && res.is_pending() {
                        repoll = false;
                        cx.waker().wake_by_ref();
                    }
                    res
                }))
            });

            exe.clear();
            assert!(joiner.join().unwrap().is_err());
        });
    }
}
