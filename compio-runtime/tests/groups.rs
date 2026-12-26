//! Task groups and the scheduler hook, only with `--cfg compio_sim`.
#![cfg(compio_sim)]

use std::{
    cell::{Cell, RefCell},
    future::poll_fn,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Poll, Waker},
    time::Duration,
};

use compio_runtime::{JoinError, Runtime, Scheduler, SchedulerFactory, TaskGroup, TaskKey};

/// Polls the most recently scheduled task first.
struct Lifo {
    stack: Vec<TaskKey>,
    scheduled: Arc<Mutex<Vec<TaskKey>>>,
}

impl Scheduler for Lifo {
    fn schedule(&mut self, key: TaskKey) {
        self.scheduled.lock().unwrap().push(key);
        self.stack.push(key);
    }

    fn next(&mut self) -> Option<TaskKey> {
        self.stack.pop()
    }
}

#[test]
fn builder_installs_scheduler() {
    let scheduled = Arc::new(Mutex::new(Vec::new()));
    let factory_scheduled = scheduled.clone();
    let rt = Runtime::builder()
        .scheduler(SchedulerFactory::new(move || {
            Box::new(Lifo {
                stack: Vec::new(),
                scheduled: factory_scheduled.clone(),
            })
        }))
        .build()
        .unwrap();

    let order = rt.block_on(async {
        let order = Rc::new(RefCell::new(Vec::new()));
        let rt = Runtime::current();
        let handles: Vec<_> = (1..=3)
            .map(|i| {
                let order = order.clone();
                rt.with_group(TaskGroup(i), || {
                    compio_runtime::spawn(async move { order.borrow_mut().push(i) })
                })
            })
            .collect();
        for handle in handles {
            handle.await.unwrap();
        }
        order.take()
    });

    assert_eq!(order, [3, 2, 1]);
    // The three spawned tasks went through it.
    assert!(scheduled.lock().unwrap().len() >= 3);
}

#[test]
#[cfg(feature = "time")]
fn cancel_group_kills_parked_tasks() {
    let rt = Runtime::new().unwrap();
    rt.block_on(async {
        let rt = Runtime::current();
        let reached = Rc::new(Cell::new(false));

        // A group: a main task that spawns a worker, both parked on timers.
        let main = {
            let reached = reached.clone();
            rt.with_group(TaskGroup(1), || {
                compio_runtime::spawn(async move {
                    let worker = compio_runtime::spawn(async move {
                        compio_runtime::time::sleep(Duration::from_secs(3600)).await;
                        reached.set(true);
                    });
                    worker.await.ok();
                    compio_runtime::time::sleep(Duration::from_secs(3600)).await;
                })
            })
        };
        // Another group, which must keep running.
        let (tx, rx) = oneshot::channel::<u32>();
        let survivor = rt.with_group(TaskGroup(2), || {
            compio_runtime::spawn(async move { rx.await.unwrap() })
        });
        compio_runtime::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(rt.num_alive_tasks(), 3);

        assert_eq!(rt.cancel_group(TaskGroup(1)), 2);
        tx.send(7).unwrap();
        // The block_on future waits for the killed task; the runtime must not
        // sleep on the hour-long timers to get there.
        assert!(matches!(main.await, Err(JoinError::Cancelled)));
        assert!(!reached.get());
        assert_eq!(survivor.await.unwrap(), 7);
        assert_eq!(rt.num_alive_tasks(), 0);
    });
}

#[test]
fn cancel_group_from_a_task_in_the_group() {
    let rt = Runtime::new().unwrap();
    let res = rt.block_on(async {
        let rt = Runtime::current();
        rt.with_group(TaskGroup(5), || {
            compio_runtime::spawn(async {
                let rt = Runtime::current();
                assert_eq!(rt.current_group(), TaskGroup(5));
                rt.cancel_group(rt.current_group());
                std::future::pending::<()>().await
            })
        })
        .await
    });
    assert!(matches!(res, Err(JoinError::Cancelled)));
}

#[test]
fn has_scheduled_tasks_sees_wake_from_another_runtime() {
    let a = Runtime::new().unwrap();
    let b = Runtime::new().unwrap();
    let parked: Rc<RefCell<Option<Waker>>> = Rc::default();
    let woken = Rc::new(Cell::new(false));

    // A task on `b` parks itself.
    let task = {
        let (parked, woken) = (parked.clone(), woken.clone());
        b.spawn(poll_fn(move |cx| {
            if woken.get() {
                Poll::Ready(())
            } else {
                *parked.borrow_mut() = Some(cx.waker().clone());
                Poll::Pending
            }
        }))
    };
    assert!(b.has_scheduled_tasks());
    b.enter(|| b.run());
    assert!(!b.has_scheduled_tasks());

    // A task on `a`, on the same thread, wakes it.
    a.spawn(async move {
        woken.set(true);
        parked.borrow_mut().take().unwrap().wake();
    })
    .detach();
    a.enter(|| a.run());
    assert!(b.has_scheduled_tasks());
    b.enter(|| b.run());
    assert!(task.is_finished());
    assert!(!b.has_scheduled_tasks());
}
