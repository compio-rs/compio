//! Control of a runtime by a simulator, only with `--cfg compio_sim`.
#![cfg(compio_sim)]

use std::{
    cell::{Cell, RefCell},
    future::pending,
    rc::Rc,
    time::Duration,
};

use compio_runtime::{
    JoinError, Runtime,
    sim::{Picker, TaskKey},
    spawn, yield_now,
};

/// Picks the first or the last ready task.
struct Pick {
    last: bool,
}

impl Picker for Pick {
    fn pick(&mut self, ready: &[TaskKey]) -> TaskKey {
        *if self.last {
            ready.last()
        } else {
            ready.first()
        }
        .unwrap()
    }
}

/// Runs the runtime the way a simulator does, without `block_on`.
fn run_until_idle(rt: &Runtime) {
    while rt.has_scheduled_tasks() || rt.current_timeout() == Some(Duration::ZERO) {
        rt.enter(|| rt.run());
        rt.poll_with(Some(Duration::ZERO));
    }
}

#[test]
fn the_picker_orders_the_tasks() {
    for (last, expected) in [(false, [1, 2, 3]), (true, [3, 2, 1])] {
        let rt = Runtime::new().unwrap();
        rt.set_picker(Pick { last });
        let order = Rc::new(RefCell::new(Vec::new()));
        for i in 1..=3 {
            let order = order.clone();
            rt.spawn(async move { order.borrow_mut().push(i) }).detach();
        }
        assert!(rt.has_scheduled_tasks());
        run_until_idle(&rt);
        assert!(!rt.has_scheduled_tasks());
        assert_eq!(*order.borrow(), expected);
    }
}

/// A task that yields is ready again only after the driver was polled, even
/// for a picker that would pick it at once.
#[test]
fn a_picker_cannot_undo_yield_now() {
    let rt = Runtime::new().unwrap();
    rt.set_picker(Pick { last: true });
    let order = Rc::new(RefCell::new(Vec::new()));
    for i in 1..=3 {
        let order = order.clone();
        rt.spawn(async move {
            order.borrow_mut().push((i, "before"));
            yield_now().await;
            order.borrow_mut().push((i, "after"));
        })
        .detach();
    }

    assert!(!rt.enter(|| rt.run()));
    let before = [(3, "before"), (2, "before"), (1, "before")];
    assert_eq!(*order.borrow(), before);

    rt.poll_with(Some(Duration::ZERO));
    assert!(rt.has_scheduled_tasks());
    assert!(!rt.enter(|| rt.run()));
    // Woken in the order they yielded: 3, 2, 1. The last of them goes first.
    let after = [(1, "after"), (2, "after"), (3, "after")];
    assert_eq!(order.borrow()[3..], after);
}

#[test]
fn clear_leaves_nothing_behind() {
    struct SpawnOnDrop {
        left: usize,
        drops: Rc<Cell<usize>>,
    }

    impl Drop for SpawnOnDrop {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
            if self.left == 0 {
                return;
            }
            let next = SpawnOnDrop {
                left: self.left - 1,
                drops: self.drops.clone(),
            };
            spawn(async move {
                let _next = next;
                unreachable!("the runtime was cleared");
            })
            .detach();
        }
    }

    let cleared = Runtime::new().unwrap();
    let drops = Rc::new(Cell::new(0));
    let guard = SpawnOnDrop {
        left: 3,
        drops: drops.clone(),
    };
    cleared
        .spawn(async move {
            let _guard = guard;
            pending::<()>().await;
        })
        .detach();
    // Its wake is deferred until the next driver poll.
    cleared
        .spawn(async {
            yield_now().await;
            unreachable!("the runtime was cleared");
        })
        .detach();

    cleared.enter(|| cleared.run());

    cleared.clear();
    assert_eq!(drops.get(), 4);
    assert_eq!(cleared.num_alive_tasks(), 0);
    run_until_idle(&cleared);

    assert_eq!(
        cleared
            .block_on(async { spawn(async { 42 }).await })
            .unwrap(),
        42
    );
}

#[test]
fn a_task_cannot_clear_its_own_runtime() {
    let rt = Runtime::new().unwrap();
    let dropped = Rc::new(Cell::new(false));

    struct SetOnDrop(Rc<Cell<bool>>);

    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    let guard = SetOnDrop(dropped.clone());
    let task = rt.spawn(async move {
        let _guard = guard;
        Runtime::current().clear();
        pending::<()>().await;
    });
    let other = rt.spawn(async { 42 });
    run_until_idle(&rt);

    // The panic is the task's own, and the runtime is still whole.
    assert!(dropped.get());
    let Err(JoinError::Panicked(panic)) = rt.block_on(task) else {
        panic!("the task did not panic");
    };
    assert_eq!(
        *panic.downcast_ref::<&str>().unwrap(),
        "Runtime::clear was called by a task of the same runtime"
    );
    assert_eq!(rt.block_on(other).unwrap(), 42);
    rt.clear();
    assert_eq!(rt.num_alive_tasks(), 0);
}
