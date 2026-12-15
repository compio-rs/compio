use std::{cell::Cell, rc::Rc, time::Duration};

use compio_runtime::{Runtime, spawn, yield_now};

#[test]
fn spawned_tasks_resume_only_after_driver_poll() {
    let runtime = Runtime::new().unwrap();
    for workers in [1, 2] {
        let resumed = Rc::new(Cell::new(0));
        runtime.enter(|| {
            for _ in 0..workers {
                let resumed = resumed.clone();
                spawn(async move {
                    for _ in 0..3 {
                        yield_now().await;
                        resumed.set(resumed.get() + 1);
                    }
                })
                .detach();
            }

            for round in 0..3 {
                runtime.run();
                assert_eq!(resumed.get(), round * workers);
                assert_eq!(runtime.current_timeout(), Some(Duration::ZERO));
                runtime.poll_with(None);
            }
            runtime.run();
            assert_eq!(resumed.get(), 3 * workers);
            assert_eq!(runtime.current_timeout(), None);
        });
    }
}

#[cfg(feature = "time")]
#[test]
fn yield_now_lets_due_timers_complete() {
    use std::{
        pin::pin,
        sync::{Arc, Mutex},
        time::Instant,
    };

    use compio_runtime::time::{Clock, sleep_until};
    use futures_util::poll;

    struct TestClock(Mutex<Instant>);

    impl Clock for TestClock {
        fn now(&self) -> Instant {
            *self.0.lock().unwrap()
        }
    }

    let now = Instant::now();
    let deadline = now + Duration::from_secs(1);
    let clock = Arc::new(TestClock(Mutex::new(now)));
    let runtime = Runtime::builder().clock(clock.clone()).build().unwrap();
    runtime.block_on(async {
        let task = spawn(async move {
            let mut sleep = pin!(sleep_until(deadline));
            assert!(poll!(sleep.as_mut()).is_pending());
            *clock.0.lock().unwrap() = deadline;

            yield_now().await;
            assert!(poll!(sleep).is_ready());
        });
        yield_now().await;
        task.await.unwrap();
    });
}
