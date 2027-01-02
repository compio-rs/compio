use std::{
    cell::{Cell, RefCell},
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

use compio_executor::{Executor, ExecutorConfig, JoinError, JoinHandle, Timer};

std::thread_local! {
    static EXE: Executor = Executor::new();
}

fn setup_log() {
    #[cfg(feature = "enable_log")]
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init()
        .ok();
}

fn spawn<F: Future + 'static>(f: F) -> JoinHandle<F::Output> {
    EXE.with(|exe| exe.spawn(f))
}

fn block_on<F: Future + 'static>(f: F) -> F::Output {
    EXE.with(|exe| {
        let cx = &mut Context::from_waker(Waker::noop());
        let mut f = pin!(f);
        loop {
            if let Poll::Ready(res) = f.as_mut().poll(cx) {
                return res;
            }
            exe.tick();
        }
    })
}

struct Yield(bool);

impl Future for Yield {
    type Output = ();

    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

async fn yield_now() {
    Yield(false).await
}

#[test]
fn test_executor_runs_to_completion() {
    setup_log();

    block_on(async {
        let values = std::rc::Rc::new(RefCell::new(Vec::new()));

        let a = {
            let values = values.clone();
            spawn(async move {
                for i in 0..5 {
                    values.borrow_mut().push(("a", i));
                    yield_now().await;
                }
                10usize
            })
        };

        let b = {
            let values = values.clone();
            spawn(async move {
                for i in 0..3 {
                    values.borrow_mut().push(("b", i));
                    yield_now().await;
                }
                20usize
            })
        };

        let ra = a.await.unwrap();
        let rb = b.await.unwrap();

        assert_eq!(ra, 10);
        assert_eq!(rb, 20);

        let values = values.borrow();
        assert_eq!(values.iter().filter(|(t, _)| *t == "a").count(), 5);
        assert_eq!(values.iter().filter(|(t, _)| *t == "b").count(), 3);
    });
}

#[test]
fn test_final_self_wake_preserves_ready_order() {
    let exe = std::rc::Rc::new(Executor::with_config(ExecutorConfig {
        max_polls_per_tick: 1,
        ..Default::default()
    }));
    let order = std::rc::Rc::new(RefCell::new(Vec::new()));
    let inner = exe.clone();
    let first = order.clone();
    exe.spawn(std::future::poll_fn(move |cx| {
        first.borrow_mut().push(1);
        cx.waker().wake_by_ref();
        cx.waker().wake_by_ref();
        let last = first.clone();
        inner
            .spawn(async move { last.borrow_mut().push(3) })
            .detach();
        Poll::Ready(())
    }))
    .detach();
    let second = order.clone();
    exe.spawn(async move { second.borrow_mut().push(2) })
        .detach();

    assert!(exe.tick());
    assert!(exe.tick());
    assert!(!exe.tick());
    assert_eq!(*order.borrow(), [1, 2, 3]);
    assert_eq!(exe.num_alive_tasks(), 0);
}

#[test]
fn test_clock_is_only_used_for_adaptive_ticks() {
    use std::{
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    struct StepClock(Mutex<Instant>);

    impl compio_executor::Clock for StepClock {
        fn now(&self) -> Instant {
            let mut now = self.0.lock().unwrap();
            *now += Duration::from_secs(60);
            *now
        }
    }

    let start = Instant::now();
    let clock = Arc::new(StepClock(Mutex::new(start)));
    let mut exe = Executor::with_config(ExecutorConfig {
        max_polls_per_tick: 3,
        timer: Timer::Custom(clock.clone()),
        ..Default::default()
    });
    for _ in 0..6 {
        exe.spawn(async {}).detach();
    }

    assert!(exe.tick());
    assert_eq!(exe.num_alive_tasks(), 3);
    assert_eq!(*clock.0.lock().unwrap(), start);

    exe.set_tick_interval(Some(Duration::from_secs(1)));
    assert!(exe.tick());
    assert!(exe.tick());
    assert!(!exe.tick());
}

#[test]
fn test_cancel_before_poll_returns_canceled() {
    setup_log();

    block_on(async {
        let hit = std::rc::Rc::new(Cell::new(false));
        let hit_task = hit.clone();

        let handle = spawn(async move {
            hit_task.set(true);
            1usize
        });

        let res = handle.cancel().await;

        assert!(res.is_none());
        assert!(
            !hit.get(),
            "future body should never run after cancel-before-poll"
        );
    });
}

#[test]
fn test_cancel_during_execution_returns_canceled() {
    setup_log();

    let handle = spawn(std::future::pending::<()>());

    // Poll the task once before cancelling it.
    EXE.with(|exe| exe.tick());
    assert!(!handle.is_finished());

    assert!(block_on(handle.cancel()).is_none());
}

#[test]
fn test_join_handle_drop_cancels_task() {
    setup_log();

    block_on(async {
        let completed = std::rc::Rc::new(Cell::new(false));
        let completed_task = completed.clone();

        let handle = spawn(async move {
            for _ in 0..3 {
                yield_now().await;
            }
            completed_task.set(true);
        });

        drop(handle);

        for _ in 0..8 {
            yield_now().await;
        }

        assert!(
            !completed.get(),
            "dropping JoinHandle should cancel and prevent completion"
        );
    });
}

#[test]
fn unclaimed_result_drops_on_executor_thread() {
    use std::{marker::PhantomData, rc::Rc, sync::mpsc, thread};

    struct Output(mpsc::Sender<thread::ThreadId>, PhantomData<Rc<()>>);

    impl Drop for Output {
        fn drop(&mut self) {
            self.0.send(thread::current().id()).unwrap();
        }
    }

    enum Release {
        Before,
        After,
        DuringPoll,
    }

    for release in [Release::Before, Release::After, Release::DuringPoll] {
        let exe = Executor::new();
        let (tx, rx) = mpsc::channel();
        let (wake_tx, wake_rx) = mpsc::channel();
        let slot = Rc::new(Cell::new(None));
        let own_handle = slot.clone();
        let handle = exe.spawn(async move {
            std::future::poll_fn(|cx| {
                wake_tx.send(cx.waker().clone()).unwrap();
                Poll::Ready(())
            })
            .await;
            drop(own_handle.take());
            Output(tx, PhantomData)
        });

        match release {
            Release::Before => {
                handle.detach();
                exe.tick();
            }
            Release::After => {
                exe.tick();
                handle.detach();
            }
            Release::DuringPoll => {
                slot.set(Some(handle));
                exe.tick();
            }
        }

        let waker = wake_rx.try_recv().unwrap();
        thread::spawn(move || drop(waker)).join().unwrap();
        assert_eq!(rx.try_recv().unwrap(), thread::current().id());
    }
}

#[test]
fn test_detach_allows_task_to_continue() {
    setup_log();

    block_on(async {
        let completed = std::rc::Rc::new(Cell::new(false));
        let completed_task = completed.clone();

        let handle = spawn(async move {
            for _ in 0..4 {
                yield_now().await;
            }
            completed_task.set(true);
        });

        handle.detach();

        for _ in 0..10 {
            yield_now().await;
        }

        assert!(
            completed.get(),
            "detached task should continue running to completion"
        );
    });
}

#[test]
fn test_panic_does_not_affect_other_tasks() {
    setup_log();

    block_on(async {
        let run_count = std::rc::Rc::new(Cell::new(0));
        let run_count_task = run_count.clone();

        // This task will panic. We detach it so we aren't waiting on it
        // specifically, but we want to make sure the executor keeps
        // ticking.
        spawn(async {
            panic!("intentional panic");
        })
        .detach();

        // Give the panicked task a chance to run and panic.
        let handle = spawn(async move {
            for _ in 0..5 {
                yield_now().await;
            }
            run_count_task.set(run_count_task.get() + 1);
        });

        handle.await.unwrap();
        assert_eq!(run_count.get(), 1);
    });
}

#[test]
fn test_join_result_resume_unwind() {
    setup_log();

    block_on(async {
        let handle: JoinHandle<()> = spawn(async {
            panic!("resume_unwind panic");
        });

        let JoinError::Panicked(res) = handle.await.unwrap_err() else {
            unreachable!("Future panicked")
        };

        let Some(msg) = res.downcast_ref::<&'static str>() else {
            unreachable!("Panic payload should be a static string")
        };

        assert_eq!(*msg, "resume_unwind panic");
    });
}

#[test]
fn test_num_alive_tasks() {
    setup_log();

    let exe = Executor::new();
    assert_eq!(exe.num_alive_tasks(), 0);

    // A task is alive as soon as it is spawned, before it ever runs.
    let finishes = exe.spawn(async {});
    let pending = exe.spawn(std::future::pending::<()>());
    let cancelled = exe.spawn(std::future::pending::<()>());
    assert_eq!(exe.num_alive_tasks(), 3);

    // The finished task is gone, the ones waiting to be woken still count.
    exe.tick();
    assert!(finishes.is_finished());
    assert_eq!(exe.num_alive_tasks(), 2);

    // Detaching does not change the count, the task keeps running.
    pending.detach();
    assert_eq!(exe.num_alive_tasks(), 2);

    // Dropping the handle cancels the task; it is removed when the
    // executor processes the cancellation.
    drop(cancelled);
    exe.tick();
    assert_eq!(exe.num_alive_tasks(), 1);

    exe.clear();
    assert_eq!(exe.num_alive_tasks(), 0);
}

#[test]
fn test_replaced_waker_can_reenter_executor() {
    use std::{sync::Arc, task::Wake};

    struct OnDrop(fn(&Executor));

    impl Wake for OnDrop {
        fn wake(self: Arc<Self>) {
            unreachable!("the old waker was replaced");
        }
    }

    impl Drop for OnDrop {
        fn drop(&mut self) {
            EXE.with(self.0);
        }
    }

    let replace = |on_drop| {
        let mut handle = pin!(spawn(std::future::ready(114514)));
        let old = Waker::from(Arc::new(OnDrop(on_drop)));
        assert!(
            handle
                .as_mut()
                .poll(&mut Context::from_waker(&old))
                .is_pending()
        );
        drop(old);

        handle
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
    };

    assert!(matches!(
        replace(Executor::clear),
        Poll::Ready(Err(JoinError::Cancelled))
    ));
    assert!(matches!(
        replace(|exe| {
            exe.tick();
        }),
        Poll::Ready(Ok(114514))
    ));
}

#[test]
fn test_clear_with_join_handle_in_task() {
    setup_log();

    let exe = std::rc::Rc::new(Executor::new());
    let inner = exe.clone();
    exe.spawn(async move {
        let _ = inner.spawn(std::future::pending::<()>()).await;
    })
    .detach();
    exe.tick();
    assert_eq!(exe.num_alive_tasks(), 2);

    exe.clear();
    assert_eq!(exe.num_alive_tasks(), 0);
}

#[test]
fn test_clear_with_spawn_on_drop() {
    setup_log();

    struct SpawnOnDrop(std::rc::Rc<Executor>);

    impl Drop for SpawnOnDrop {
        fn drop(&mut self) {
            self.0.spawn(std::future::pending::<()>()).detach();
        }
    }

    let exe = std::rc::Rc::new(Executor::new());
    let guard = SpawnOnDrop(exe.clone());
    exe.spawn(async move {
        let _guard = guard;
        std::future::pending::<()>().await;
    })
    .detach();
    exe.tick();
    assert_eq!(exe.num_alive_tasks(), 1);

    exe.clear();
    assert_eq!(exe.num_alive_tasks(), 0);
}

/// Counts how often it is woken.
#[derive(Default)]
struct CountWakes(std::sync::atomic::AtomicUsize);

impl CountWakes {
    fn get(&self) -> usize {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl std::task::Wake for CountWakes {
    fn wake(self: std::sync::Arc<Self>) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

#[test]
fn test_clear_wakes_join_handle() {
    // Cleared before and after the first poll of the task.
    for ticks in [0, 1] {
        let exe = Executor::new();
        let mut handle = pin!(exe.spawn(std::future::pending::<()>()));
        for _ in 0..ticks {
            exe.tick();
        }

        let wakes = std::sync::Arc::new(CountWakes::default());
        let waker = Waker::from(wakes.clone());
        let cx = &mut Context::from_waker(&waker);
        assert!(handle.as_mut().poll(cx).is_pending());

        exe.clear();
        assert_eq!(wakes.get(), 1);
        assert!(matches!(
            handle.as_mut().poll(cx),
            Poll::Ready(Err(JoinError::Cancelled))
        ));
    }
}

#[test]
fn test_clear_wakes_task_of_another_executor() {
    let cleared = Executor::new();
    let other = Executor::new();

    let handle = cleared.spawn(std::future::pending::<()>());
    let result = std::rc::Rc::new(RefCell::new(None));
    let out = result.clone();
    other
        .spawn(async move { *out.borrow_mut() = Some(handle.await) })
        .detach();
    cleared.tick();
    assert!(!other.tick());
    assert!(result.borrow().is_none());

    cleared.clear();
    assert!(other.has_task(), "the waiting task was not woken");
    other.tick();
    assert!(matches!(*result.borrow(), Some(Err(JoinError::Cancelled))));
    assert_eq!(other.num_alive_tasks(), 0);
}

#[test]
fn test_clear_with_join_handle_in_either_order() {
    for waiter_first in [false, true] {
        let exe = Executor::new();
        let waits = |slot: std::rc::Rc<Cell<Option<JoinHandle<()>>>>| async move {
            let handle = slot.take().unwrap();
            let _ = handle.await;
            unreachable!("the executor was cleared");
        };

        let slot = std::rc::Rc::new(Cell::new(None));
        if waiter_first {
            exe.spawn(waits(slot.clone())).detach();
            slot.set(Some(exe.spawn(std::future::pending())));
        } else {
            slot.set(Some(exe.spawn(std::future::pending())));
            exe.spawn(waits(slot.clone())).detach();
        }
        exe.tick();
        assert_eq!(exe.num_alive_tasks(), 2);

        exe.clear();
        assert_eq!(exe.num_alive_tasks(), 0);
        assert!(!exe.tick());
    }
}

#[test]
fn test_clear_does_not_wake_released_join_handle() {
    for release in [JoinHandle::detach, drop] {
        let exe = Executor::new();
        let mut handle = exe.spawn(std::future::pending::<()>());
        exe.tick();

        let wakes = std::sync::Arc::new(CountWakes::default());
        let waker = Waker::from(wakes.clone());
        let cx = &mut Context::from_waker(&waker);
        assert!(std::pin::Pin::new(&mut handle).poll(cx).is_pending());
        release(handle);

        exe.clear();
        assert_eq!(exe.num_alive_tasks(), 0);
        assert_eq!(wakes.get(), 0);
        drop(waker);
        assert_eq!(
            std::sync::Arc::strong_count(&wakes),
            1,
            "the waker was leaked"
        );
    }
}

#[test]
fn test_join_waker_can_reenter_cleared_executor() {
    struct OnWake(fn(&Executor));

    impl std::task::Wake for OnWake {
        fn wake(self: std::sync::Arc<Self>) {
            EXE.with(self.0);
        }
    }

    std::thread_local! {
        static WAKES: Cell<usize> = const { Cell::new(0) };
        static DROPS: Cell<usize> = const { Cell::new(0) };
    }

    struct CountDrop;

    impl Drop for CountDrop {
        fn drop(&mut self) {
            DROPS.set(DROPS.get() + 1);
        }
    }

    fn spawn_guarded(exe: &Executor) {
        WAKES.set(WAKES.get() + 1);
        let guard = CountDrop;
        exe.spawn(async move {
            let _guard = guard;
            unreachable!("the executor is being cleared");
        })
        .detach();
    }

    let clear_with = |on_wake| {
        let mut handle = pin!(spawn(std::future::pending::<()>()));
        // A second task, to have one left when the waker runs.
        spawn(std::future::pending::<()>()).detach();
        let waker = Waker::from(std::sync::Arc::new(OnWake(on_wake)));
        let cx = &mut Context::from_waker(&waker);
        assert!(handle.as_mut().poll(cx).is_pending());
        EXE.with(|exe| {
            exe.tick();
            exe.clear();
            assert_eq!(exe.num_alive_tasks(), 0);
            assert!(!exe.tick());
        });
        assert!(matches!(
            handle.as_mut().poll(cx),
            Poll::Ready(Err(JoinError::Cancelled))
        ));
    };

    clear_with(spawn_guarded);
    assert_eq!((WAKES.get(), DROPS.get()), (1, 1));
    clear_with(|exe| {
        spawn_guarded(exe);
        exe.clear();
    });
    assert_eq!((WAKES.get(), DROPS.get()), (2, 2));
}
