use std::{cell::Cell, future::poll_fn, rc::Rc, task::Poll, time::Duration};

use compio_runtime::Runtime;

const CAP: u32 = 13;

fn polls_per_tick(target: Duration) -> [u32; 8] {
    let runtime = Runtime::builder()
        .target_tick_duration(target)
        .max_polls_per_tick(CAP)
        .build()
        .unwrap();
    let polls = Rc::new(Cell::new(0));
    let count = polls.clone();
    runtime
        .spawn(poll_fn(move |cx| {
            count.set(count.get() + 1);
            cx.waker().wake_by_ref();
            Poll::<()>::Pending
        }))
        .detach();

    std::array::from_fn(|_| {
        assert!(runtime.run());
        polls.replace(0)
    })
}

#[test]
fn poll_limit_grows_to_the_configured_cap() {
    let sizes = polls_per_tick(Duration::MAX);
    assert_eq!(sizes[0], 1);
    assert!(sizes.iter().all(|n| (1..=CAP).contains(n)));
    assert_eq!(sizes.last(), Some(&CAP));
}

#[test]
fn zero_target_polls_once_per_tick() {
    assert_eq!(polls_per_tick(Duration::ZERO), [1; 8]);
}
