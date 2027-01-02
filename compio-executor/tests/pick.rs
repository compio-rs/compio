//! The choice of the next task by a picker, only with `--cfg compio_sim`.
#![cfg(compio_sim)]

use std::{
    cell::{Cell, RefCell},
    future::{Future, pending, poll_fn},
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
    task::Poll,
};

use compio_executor::{Executor, ExecutorConfig, Picker, TaskKey};

struct First;

impl Picker for First {
    fn pick(&mut self, ready: &[TaskKey]) -> TaskKey {
        ready[0]
    }
}

/// Picks with a xorshift generator.
struct Seeded(u64);

impl Picker for Seeded {
    fn pick(&mut self, ready: &[TaskKey]) -> TaskKey {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ready[(self.0 % ready.len() as u64) as usize]
    }
}

fn yield_now() -> impl Future<Output = ()> {
    let mut yielded = false;
    poll_fn(move |cx| {
        if yielded {
            return Poll::Ready(());
        }
        yielded = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
}

/// The order in which tasks that yield, spawn and finish are polled.
fn poll_order(exe: Executor) -> Vec<(usize, usize)> {
    let exe = Rc::new(exe);
    let order = Rc::new(RefCell::new(Vec::new()));
    for task in 0..5 {
        let order = order.clone();
        let inner = Rc::downgrade(&exe);
        exe.spawn(async move {
            for step in 0..=task {
                order.borrow_mut().push((task, step));
                yield_now().await;
            }
            let child = order.clone();
            let exe = inner.upgrade().unwrap();
            exe.spawn(async move { child.borrow_mut().push((task, 100)) })
                .detach();
        })
        .detach();
    }
    while exe.tick() {}
    assert_eq!(exe.num_alive_tasks(), 0);
    order.take()
}

fn with_picker(picker: impl Picker) -> Executor {
    let exe = Executor::new();
    exe.set_picker(picker);
    exe
}

#[test]
fn picking_the_first_task_keeps_the_order() {
    let plain = poll_order(Executor::new());
    assert_eq!(poll_order(with_picker(First)), plain);
}

/// The picked task runs first, and the others keep their order, wherever it was
/// in the list. A task spawned afterwards still goes to the end.
#[test]
fn the_other_tasks_keep_their_order() {
    /// Picks the task at this place, and then always the first.
    struct Once(Option<usize>);

    impl Picker for Once {
        fn pick(&mut self, ready: &[TaskKey]) -> TaskKey {
            ready[self.0.take().unwrap_or(0)]
        }
    }

    // The only task, and the first, the middle ones and the last of several.
    for count in 1..=4 {
        for picked in 0..count {
            let exe = Rc::new(with_picker(Once(Some(picked))));
            let order = Rc::new(RefCell::new(Vec::new()));
            for task in 0..count {
                let (inner, order) = (exe.clone(), order.clone());
                exe.spawn(async move {
                    order.borrow_mut().push(task);
                    if task == picked {
                        let last = order.clone();
                        inner
                            .spawn(async move { last.borrow_mut().push(100) })
                            .detach();
                    }
                })
                .detach();
            }
            assert!(!exe.tick());

            let mut expected = vec![picked];
            expected.extend((0..count).filter(|task| *task != picked));
            expected.push(100);
            assert_eq!(*order.borrow(), expected);
            assert_eq!(exe.num_alive_tasks(), 0);
        }
    }
}

#[test]
fn a_seed_gives_one_order() {
    let mut plain = poll_order(Executor::new());
    let first = poll_order(with_picker(Seeded(7)));
    assert_eq!(poll_order(with_picker(Seeded(7))), first);
    assert_ne!(poll_order(with_picker(Seeded(8))), first);
    assert_ne!(first, plain);

    plain.sort();
    for seed in 1..if cfg!(miri) { 10 } else { 1000 } {
        let mut order = poll_order(with_picker(Seeded(seed)));
        order.sort();
        assert_eq!(order, plain, "seed {seed} lost or repeated a poll");
    }
}

#[test]
fn picking_a_task_that_is_not_ready_panics() {
    /// Always picks the first task it has seen.
    struct Stuck(Option<TaskKey>);

    impl Picker for Stuck {
        fn pick(&mut self, ready: &[TaskKey]) -> TaskKey {
            *self.0.get_or_insert(ready[0])
        }
    }

    for finishes in [true, false] {
        let exe = with_picker(Stuck(None));
        exe.spawn(async move {
            if !finishes {
                pending::<()>().await;
            }
        })
        .detach();
        exe.spawn(async {}).detach();

        let panic = catch_unwind(AssertUnwindSafe(|| exe.tick())).unwrap_err();
        assert_eq!(
            *panic.downcast_ref::<&str>().unwrap(),
            "Picker::pick returned a task that is not ready"
        );
        assert_eq!(exe.num_alive_tasks(), if finishes { 1 } else { 2 });
    }
}

/// Spawns another one of itself when dropped, `left` times.
struct Respawn {
    exe: Rc<Executor>,
    left: usize,
    drops: Rc<Cell<usize>>,
    ran: Rc<Cell<bool>>,
}

impl Drop for Respawn {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
        if self.left == 0 {
            return;
        }
        let next = Respawn {
            exe: self.exe.clone(),
            left: self.left - 1,
            drops: self.drops.clone(),
            ran: self.ran.clone(),
        };
        self.exe
            .spawn(async move {
                next.ran.set(true);
                pending::<()>().await;
            })
            .detach();
    }
}

/// How a simulator crashes one process, which has an executor of its own.
#[test]
fn a_crash_clears_one_executor() {
    let one_poll = || {
        let exe = Executor::with_config(ExecutorConfig {
            max_polls_per_tick: 1,
            ..Default::default()
        });
        exe.set_picker(Seeded(7));
        Rc::new(exe)
    };

    for own_task in [false, true] {
        let (crashing, other) = (one_poll(), one_poll());
        let (drops, ran) = <(Rc<Cell<usize>>, Rc<Cell<bool>>)>::default();
        let (crash, polls) = <(Rc<Cell<bool>>, Rc<Cell<usize>>)>::default();

        let guard = Respawn {
            exe: crashing.clone(),
            left: 3,
            drops: drops.clone(),
            ran: ran.clone(),
        };
        crashing
            .spawn(async move {
                let _guard = guard;
                pending::<()>().await;
            })
            .detach();
        let count = polls.clone();
        crashing
            .spawn(async move {
                loop {
                    count.set(count.get() + 1);
                    yield_now().await;
                }
            })
            .detach();

        let request = crash.clone();
        let killer = async move {
            for _ in 0..8 {
                yield_now().await;
            }
            request.set(true);
            pending::<()>().await;
        };
        if own_task { &crashing } else { &other }
            .spawn(killer)
            .detach();

        // One poll per tick returns here before any other task runs.
        while !crash.get() {
            crashing.tick();
            if !crash.get() {
                other.tick();
            }
        }
        let before = polls.get();
        crashing.clear();

        assert_eq!(drops.get(), 4);
        assert_eq!(crashing.num_alive_tasks(), 0);
        assert!(!crashing.has_task());
        while other.tick() {}
        assert!(!crashing.tick());
        assert!(!ran.get());
        assert_eq!(polls.get(), before);

        // The executor still works, for the next start of the process.
        let task = crashing.spawn(async {});
        crashing.tick();
        assert!(task.is_finished());
    }
}

#[test]
fn a_task_can_replace_the_picker() {
    struct Last;

    impl Picker for Last {
        fn pick(&mut self, ready: &[TaskKey]) -> TaskKey {
            *ready.last().unwrap()
        }
    }

    let exe = Rc::new(with_picker(First));
    let order = Rc::new(RefCell::new(Vec::new()));
    let inner = exe.clone();
    exe.spawn(async move {
        assert!(inner.is_polling());
        inner.set_picker(Last);
    })
    .detach();
    for i in 1..=3 {
        let order = order.clone();
        exe.spawn(async move { order.borrow_mut().push(i) })
            .detach();
    }
    exe.tick();
    assert!(!exe.is_polling());
    assert_eq!(*order.borrow(), [3, 2, 1]);
}

#[test]
fn a_picker_cannot_replace_itself() {
    struct Replaces(std::rc::Weak<Executor>);

    impl Picker for Replaces {
        fn pick(&mut self, ready: &[TaskKey]) -> TaskKey {
            self.0.upgrade().unwrap().set_picker(First);
            ready[0]
        }
    }

    let exe = Rc::new(Executor::new());
    exe.set_picker(Replaces(Rc::downgrade(&exe)));
    let task = exe.spawn(async {});
    let panic = catch_unwind(AssertUnwindSafe(|| exe.tick())).unwrap_err();
    let message = panic.downcast_ref::<String>().unwrap();
    assert!(message.starts_with("set_picker was called from Picker::pick"));

    // The task is still ready.
    exe.set_picker(First);
    exe.tick();
    assert!(task.is_finished());
}
