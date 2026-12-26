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

/// Task groups and the scheduler hook, only with `--cfg compio_sim`.
#[cfg(compio_sim)]
mod hooks {
    use compio_executor::{Scheduler, SchedulerFactory, TaskGroup, TaskKey};

    use super::*;

    #[test]
    fn test_group_is_inherited_by_spawned_tasks() {
        setup_log();

        let exe = std::rc::Rc::new(Executor::new());
        let seen = std::rc::Rc::new(RefCell::new(Vec::new()));

        let task = {
            let (exe2, seen) = (exe.clone(), seen.clone());
            exe.with_group(TaskGroup(7), || {
                exe.spawn(async move {
                    seen.borrow_mut().push(("parent", exe2.current_group()));
                    let exe3 = exe2.clone();
                    let seen2 = seen.clone();
                    let child = exe2.spawn(async move {
                        seen2.borrow_mut().push(("child", exe3.current_group()));
                        // A nested scope overrides the inherited group.
                        let seen3 = seen2.clone();
                        let exe4 = exe3.clone();
                        exe3.with_group(TaskGroup(9), || {
                            exe3.spawn(async move {
                                seen3.borrow_mut().push(("other", exe4.current_group()));
                            })
                        })
                        .await
                        .unwrap();
                        seen2.borrow_mut().push(("child", exe3.current_group()));
                    });
                    child.await.unwrap();
                })
            })
        };
        let ungrouped = {
            let (exe2, seen) = (exe.clone(), seen.clone());
            exe.spawn(async move {
                seen.borrow_mut().push(("ungrouped", exe2.current_group()));
            })
        };
        assert_eq!(exe.current_group(), TaskGroup::NONE);

        let cx = &mut Context::from_waker(Waker::noop());
        let mut task = pin!(task);
        while task.as_mut().poll(cx).is_pending() {
            exe.tick();
            // The caller's group is restored after every tick.
            assert_eq!(exe.current_group(), TaskGroup::NONE);
        }
        drop(ungrouped);

        let mut seen = seen.take();
        seen.sort();
        assert_eq!(
            seen,
            [
                ("child", TaskGroup(7)),
                ("child", TaskGroup(7)),
                ("other", TaskGroup(9)),
                ("parent", TaskGroup(7)),
                ("ungrouped", TaskGroup::NONE),
            ]
        );
    }

    #[test]
    fn test_with_group_restores_on_unwind() {
        let exe = Executor::new();
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            exe.with_group(TaskGroup(3), || panic!("boom"))
        }));
        assert!(res.is_err());
        assert_eq!(exe.current_group(), TaskGroup::NONE);
    }

    /// Sets a flag when dropped.
    struct DropFlag(std::rc::Rc<Cell<bool>>);

    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    #[test]
    fn test_cancel_group_drops_only_that_group() {
        setup_log();

        let exe = std::rc::Rc::new(Executor::new());
        let parked_dropped = std::rc::Rc::new(Cell::new(false));
        let queued_dropped = std::rc::Rc::new(Cell::new(false));

        let (parked, queued, child) = exe.with_group(TaskGroup(1), || {
            let guard = DropFlag(parked_dropped.clone());
            let parked = exe.spawn(async move {
                let _guard = guard;
                std::future::pending::<()>().await
            });
            let guard = DropFlag(queued_dropped.clone());
            let queued = exe.spawn(async move {
                let _guard = guard;
                loop {
                    yield_now().await;
                }
            });
            // Spawned from inside a grouped task, so it inherits the group.
            let inner = exe.clone();
            let child = exe
                .spawn(async move { inner.spawn(std::future::pending::<()>()).await.unwrap_err() });
            (parked, queued, child)
        });
        let other = exe.with_group(TaskGroup(2), || {
            exe.spawn(async {
                loop {
                    yield_now().await;
                }
            })
        });
        // Waits for a killed task from outside the group.
        let waiter = exe.spawn(async move { parked.await.unwrap_err() });

        exe.tick();
        assert_eq!(exe.num_alive_tasks(), 6);
        assert!(!parked_dropped.get() && !queued_dropped.get());

        assert_eq!(exe.cancel_group(TaskGroup(1)), 4);
        // Cancelling twice marks nothing new.
        assert_eq!(exe.cancel_group(TaskGroup(1)), 0);
        // Deferred until the executor runs again.
        assert!(!parked_dropped.get());
        assert!(exe.has_task());

        exe.tick();
        assert!(parked_dropped.get() && queued_dropped.get());
        assert!(queued.is_finished() && child.is_finished());
        assert!(!other.is_finished());
        // The waiter was woken and saw the cancellation.
        assert!(waiter.is_finished());
        assert!(matches!(
            block_on_local(&exe, waiter),
            Ok(JoinError::Cancelled)
        ));
        assert!(matches!(
            block_on_local(&exe, queued),
            Err(JoinError::Cancelled)
        ));
        assert_eq!(exe.num_alive_tasks(), 1);
        drop(other);
        exe.tick();
        assert_eq!(exe.num_alive_tasks(), 0);
    }

    fn block_on_local<F: Future>(exe: &Executor, f: F) -> F::Output {
        let cx = &mut Context::from_waker(Waker::noop());
        let mut f = pin!(f);
        loop {
            if let Poll::Ready(res) = f.as_mut().poll(cx) {
                return res;
            }
            exe.tick();
        }
    }

    #[test]
    fn test_cancel_group_from_inside_the_task() {
        setup_log();

        let exe = std::rc::Rc::new(Executor::new());
        let after = std::rc::Rc::new(Cell::new(false));

        // A task that kills its own group is dropped once its poll returns.
        let suicide = {
            let (inner, after) = (exe.clone(), after.clone());
            exe.with_group(TaskGroup(1), || {
                exe.spawn(async move {
                    assert_eq!(inner.cancel_group(TaskGroup(1)), 1);
                    yield_now().await;
                    after.set(true);
                })
            })
        };
        // A task that kills its own group and completes in the same poll
        // completes.
        let finisher = {
            let inner = exe.clone();
            exe.with_group(TaskGroup(2), || {
                exe.spawn(async move {
                    inner.cancel_group(TaskGroup(2));
                    42
                })
            })
        };

        exe.tick();
        exe.tick();
        assert!(!after.get());
        assert!(matches!(
            block_on_local(&exe, suicide),
            Err(JoinError::Cancelled)
        ));
        assert!(matches!(block_on_local(&exe, finisher), Ok(42)));
        assert_eq!(exe.num_alive_tasks(), 0);
    }

    #[test]
    fn test_cancel_group_kills_tasks_spawned_by_destructors() {
        setup_log();

        struct SpawnOnDrop(std::rc::Rc<Executor>, std::rc::Rc<Cell<bool>>);

        impl Drop for SpawnOnDrop {
            fn drop(&mut self) {
                let ran = self.1.clone();
                self.0
                    .spawn(async move {
                        ran.set(true);
                    })
                    .detach();
            }
        }

        let exe = std::rc::Rc::new(Executor::new());
        let ran = std::rc::Rc::new(Cell::new(false));
        let guard = SpawnOnDrop(exe.clone(), ran.clone());
        exe.with_group(TaskGroup(1), || {
            exe.spawn(async move {
                let _guard = guard;
                std::future::pending::<()>().await
            })
            .detach()
        });
        exe.tick();

        exe.cancel_group(TaskGroup(1));
        exe.tick();
        exe.tick();
        assert!(!ran.get());
        assert_eq!(exe.num_alive_tasks(), 0);
    }

    #[test]
    fn test_cancel_group_wakes_the_driver() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        struct Count(AtomicUsize);

        impl std::task::Wake for Count {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let count = Arc::new(Count(AtomicUsize::new(0)));
        let exe = Executor::with_config(ExecutorConfig {
            waker: Some(Waker::from(count.clone())),
            ..Default::default()
        });
        let task = exe.with_group(TaskGroup(1), || exe.spawn(std::future::pending::<()>()));
        exe.tick();
        let before = count.0.load(Ordering::Relaxed);

        assert_eq!(exe.cancel_group(TaskGroup(2)), 0);
        assert_eq!(count.0.load(Ordering::Relaxed), before);
        assert_eq!(exe.cancel_group(TaskGroup(1)), 1);
        assert_eq!(count.0.load(Ordering::Relaxed), before + 1);
        exe.tick();
        assert!(task.is_finished());
    }

    #[test]
    fn test_cancel_group_with_waker_on_another_thread() {
        setup_log();

        let exe = Executor::new();
        let (tx, rx) = std::sync::mpsc::channel::<Waker>();
        let task = exe.with_group(TaskGroup(1), || {
            exe.spawn(std::future::poll_fn(move |cx| {
                tx.send(cx.waker().clone()).unwrap();
                Poll::<()>::Pending
            }))
        });
        exe.tick();
        let waker = rx.recv().unwrap();

        exe.cancel_group(TaskGroup(1));
        exe.tick();
        assert_eq!(exe.num_alive_tasks(), 0);

        // Waking a killed task from elsewhere does nothing; the join handle can
        // be awaited on another thread too.
        std::thread::spawn(move || {
            waker.wake();
            let cx = &mut Context::from_waker(Waker::noop());
            let mut task = pin!(task);
            assert!(matches!(
                task.as_mut().poll(cx),
                Poll::Ready(Err(JoinError::Cancelled))
            ));
        })
        .join()
        .unwrap();
        assert!(!exe.tick());
    }

    type SchedLog = std::sync::Arc<std::sync::Mutex<Vec<(&'static str, TaskKey)>>>;

    /// Polls the most recently scheduled task first, and records what it sees.
    #[derive(Default)]
    struct Lifo {
        stack: Vec<TaskKey>,
        log: SchedLog,
    }

    impl Scheduler for Lifo {
        fn schedule(&mut self, key: TaskKey) {
            self.log.lock().unwrap().push(("schedule", key));
            self.stack.push(key);
        }

        fn next(&mut self) -> Option<TaskKey> {
            self.stack.pop()
        }

        fn remove(&mut self, key: TaskKey) {
            self.log.lock().unwrap().push(("remove", key));
        }
    }

    fn lifo_executor() -> (std::rc::Rc<Executor>, SchedLog) {
        let log: SchedLog = std::sync::Arc::default();
        let factory_log = std::sync::Arc::clone(&log);
        let exe = Executor::with_config(ExecutorConfig {
            scheduler: Some(SchedulerFactory::new(move || {
                Box::new(Lifo {
                    stack: Vec::new(),
                    log: factory_log.clone(),
                })
            })),
            ..Default::default()
        });
        (std::rc::Rc::new(exe), log)
    }

    #[test]
    fn test_scheduler_order_is_honoured() {
        setup_log();

        let (exe, log) = lifo_executor();
        let order = std::rc::Rc::new(RefCell::new(Vec::new()));
        let mut handles = Vec::new();
        for i in 0..3u64 {
            let order = order.clone();
            handles.push(exe.with_group(TaskGroup(i + 1), || {
                exe.spawn(async move {
                    order.borrow_mut().push((i, 0));
                    yield_now().await;
                    order.borrow_mut().push((i, 1));
                })
            }));
        }

        // LIFO: the last spawned task runs first, and a task that wakes itself
        // runs again before the others.
        while exe.tick() {}
        assert_eq!(
            *order.borrow(),
            [(2, 0), (2, 1), (1, 0), (1, 1), (0, 0), (0, 1)]
        );
        assert!(handles.iter().all(|h| h.is_finished()));
        assert_eq!(exe.num_alive_tasks(), 0);

        // Every runnable task was handed to the scheduler, and every task was
        // removed once finished.
        let log = log.lock().unwrap();
        let scheduled = log.iter().filter(|e| e.0 == "schedule").count();
        let removed = log.iter().filter(|e| e.0 == "remove").count();
        assert_eq!(scheduled, 6);
        assert_eq!(removed, 3);
    }

    #[test]
    fn test_scheduler_skips_tasks_that_left() {
        setup_log();

        let (exe, _log) = lifo_executor();
        let ran = std::rc::Rc::new(Cell::new(0));

        let first = {
            let ran = ran.clone();
            exe.spawn(async move { ran.set(ran.get() + 1) })
        };
        // Queued but killed and cancelled before it ever runs.
        let killed = exe.with_group(TaskGroup(1), || {
            let ran = ran.clone();
            exe.spawn(async move { ran.set(ran.get() + 10) })
        });
        let dropped = {
            let ran = ran.clone();
            exe.spawn(async move { ran.set(ran.get() + 100) })
        };
        drop(dropped);
        exe.cancel_group(TaskGroup(1));
        assert!(exe.has_task());

        while exe.tick() {}
        assert_eq!(ran.get(), 1);
        assert!(first.is_finished() && killed.is_finished());
        assert_eq!(exe.num_alive_tasks(), 0);
        assert!(!exe.has_task());
    }

    #[test]
    fn test_scheduler_with_cross_thread_wake() {
        setup_log();

        let (exe, log) = lifo_executor();
        let (tx, rx) = std::sync::mpsc::channel::<Waker>();
        let mut sent = false;
        let task = exe.spawn(std::future::poll_fn(move |cx| {
            if sent {
                Poll::Ready(())
            } else {
                sent = true;
                tx.send(cx.waker().clone()).unwrap();
                Poll::Pending
            }
        }));
        exe.tick();
        std::thread::spawn(move || rx.recv().unwrap().wake())
            .join()
            .unwrap();
        // The remote wake is drained into the scheduler on the next tick.
        exe.tick();
        assert!(task.is_finished());
        let scheduled = log
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.0 == "schedule")
            .count();
        assert_eq!(scheduled, 2);
    }

    /// Polls a random runnable task, chosen by a small seeded PRNG
    /// (xorshift64*).
    ///
    /// This is the kind of scheduler a deterministic simulation installs: the
    /// order looks random, but the same seed always gives the same order.
    struct Seeded {
        state: u64,
        runnable: Vec<TaskKey>,
    }

    impl Seeded {
        fn new(seed: u64) -> Self {
            Self {
                // xorshift must not start from zero.
                state: seed | 1,
                runnable: Vec::new(),
            }
        }

        fn next_u64(&mut self) -> u64 {
            self.state ^= self.state >> 12;
            self.state ^= self.state << 25;
            self.state ^= self.state >> 27;
            self.state.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
    }

    impl Scheduler for Seeded {
        fn schedule(&mut self, key: TaskKey) {
            self.runnable.push(key);
        }

        fn next(&mut self) -> Option<TaskKey> {
            if self.runnable.is_empty() {
                return None;
            }
            let i = (self.next_u64() % self.runnable.len() as u64) as usize;
            Some(self.runnable.swap_remove(i))
        }

        fn remove(&mut self, key: TaskKey) {
            self.runnable.retain(|k| *k != key);
        }
    }

    fn seeded_executor(seed: u64) -> Executor {
        Executor::with_config(ExecutorConfig {
            scheduler: Some(SchedulerFactory::new(move || Box::new(Seeded::new(seed)))),
            ..Default::default()
        })
    }

    /// Runs four groups, each with two tasks that yield a few times,
    /// and returns the order in which the steps ran.
    fn seeded_run(seed: u64) -> Vec<(u64, u64, u64)> {
        let exe = seeded_executor(seed);
        let order = std::rc::Rc::new(RefCell::new(Vec::new()));
        for group in 0..4u64 {
            exe.with_group(TaskGroup(group + 1), || {
                for task in 0..2u64 {
                    let order = order.clone();
                    exe.spawn(async move {
                        for step in 0..3u64 {
                            order.borrow_mut().push((group, task, step));
                            yield_now().await;
                        }
                    })
                    .detach();
                }
            });
        }
        while exe.tick() {}
        assert_eq!(exe.num_alive_tasks(), 0);
        order.take()
    }

    #[test]
    fn test_seeded_scheduler_is_reproducible() {
        setup_log();

        let first = seeded_run(42);
        assert_eq!(first.len(), 4 * 2 * 3);
        // The same seed gives the same interleaving, run after run.
        assert_eq!(first, seeded_run(42));
        // Another seed gives another interleaving, which is what lets a
        // simulation explore orders.
        assert_ne!(first, seeded_run(7));
        // Each task still runs its own steps in order.
        for group in 0..4 {
            for task in 0..2 {
                let steps: Vec<_> = first
                    .iter()
                    .filter(|e| e.0 == group && e.1 == task)
                    .map(|e| e.2)
                    .collect();
                assert_eq!(steps, [0, 1, 2]);
            }
        }
    }

    #[test]
    fn test_cancel_group_leaves_other_groups_running() {
        setup_log();

        // Four groups, each with two tasks that never finish on their
        // own, run under the seeded scheduler.
        let exe = seeded_executor(42);
        let dropped: Vec<_> = (0..4)
            .map(|_| std::rc::Rc::new(Cell::new(0usize)))
            .collect();
        let mut handles = Vec::new();
        for (group, dropped) in dropped.iter().enumerate() {
            exe.with_group(TaskGroup(group as u64 + 1), || {
                for _ in 0..2 {
                    let guard = DropCount(dropped.clone());
                    handles.push(exe.spawn(async move {
                        let _guard = guard;
                        loop {
                            yield_now().await;
                        }
                    }));
                }
            });
        }
        for _ in 0..5 {
            exe.tick();
        }

        // Cancel group 3: both of its tasks are dropped at once, the others
        // keep running.
        assert_eq!(exe.cancel_group(TaskGroup(3)), 2);
        exe.tick();
        let counts: Vec<_> = dropped.iter().map(|d| d.get()).collect();
        assert_eq!(counts, [0, 0, 2, 0]);
        assert_eq!(exe.num_alive_tasks(), 6);
        for (i, handle) in handles.iter().enumerate() {
            assert_eq!(handle.is_finished(), i / 2 == 2);
        }

        drop(handles);
        exe.tick();
        assert_eq!(exe.num_alive_tasks(), 0);
    }

    /// Counts how many guards were dropped.
    struct DropCount(std::rc::Rc<Cell<usize>>);

    impl Drop for DropCount {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
}
