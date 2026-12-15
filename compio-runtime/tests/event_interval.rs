use std::{cell::Cell, future::poll_fn, rc::Rc, task::Poll, time::Duration};

use compio_runtime::Runtime;

const CAP: usize = 13;

fn batch_sizes(target: Duration) -> [usize; 8] {
    let runtime = Runtime::builder()
        .adaptive_event_interval(target)
        .event_interval(CAP)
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
fn adaptive_interval_grows_to_the_configured_cap() {
    let sizes = batch_sizes(Duration::MAX);
    assert_eq!(sizes[0], 1);
    assert!(sizes.iter().all(|n| (1..=CAP).contains(n)));
    assert_eq!(sizes.last(), Some(&CAP));
}

#[test]
fn zero_budget_polls_once_per_run() {
    assert_eq!(batch_sizes(Duration::ZERO), [1; 8]);
}
