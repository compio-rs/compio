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

#[test]
fn virtual_time_controls_tick_duration() {
    use std::{
        sync::{Arc, Mutex},
        time::Instant,
    };

    struct ManualClock(Mutex<Instant>);

    impl compio_runtime::Clock for ManualClock {
        fn now(&self) -> Instant {
            *self.0.lock().unwrap()
        }
    }

    // Offset the clock so mixing virtual and system timestamps also fails.
    let start = Instant::now() + Duration::from_secs(60);
    let clock = Arc::new(ManualClock(Mutex::new(start)));
    let target = Duration::from_secs(1);
    let runtime = Runtime::builder()
        .clock(clock.clone())
        .max_polls_per_tick(2)
        .target_tick_duration(target)
        .build()
        .unwrap();

    #[cfg(feature = "time")]
    let _timer = runtime.enter(|| compio_runtime::time::sleep(target));

    runtime.spawn(async {}).detach();
    runtime
        .spawn(async move { *clock.0.lock().unwrap() += 3 * target })
        .detach();
    for _ in 0..4 {
        runtime.spawn(async {}).detach();
    }

    // Drive the runtime directly, without installing it as the current runtime.
    assert!(runtime.run());
    assert_eq!(runtime.num_alive_tasks(), 5);
    assert!(runtime.run());
    assert_eq!(runtime.num_alive_tasks(), 3);
    #[cfg(feature = "time")]
    assert_eq!(runtime.current_timeout(), Some(Duration::ZERO));

    // Advancing time shrinks the next tick. Pausing it lets the limit recover.
    assert!(runtime.run());
    assert_eq!(runtime.num_alive_tasks(), 2);
    assert!(!runtime.run());
}
