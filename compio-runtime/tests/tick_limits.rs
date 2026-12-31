use std::{cell::Cell, future::poll_fn, rc::Rc, task::Poll, thread, time::Duration};

use compio_runtime::Runtime;

const CAP: u32 = 13;

/// Spawns a task that yields for ever, and returns the count of its polls and
/// the time that each of them takes.
fn spawn_yielding(runtime: &Runtime) -> (Rc<Cell<u32>>, Rc<Cell<Duration>>) {
    let polls = Rc::new(Cell::new(0));
    let cost = Rc::new(Cell::new(Duration::ZERO));
    let (count, work) = (polls.clone(), cost.clone());
    runtime
        .spawn(poll_fn(move |cx| {
            count.set(count.get() + 1);
            if !work.get().is_zero() {
                thread::sleep(work.get());
            }
            cx.waker().wake_by_ref();
            Poll::<()>::Pending
        }))
        .detach();
    (polls, cost)
}

fn polls_per_tick(target: Duration) -> [u32; 8] {
    let runtime = Runtime::builder()
        .tick_interval(target)
        .event_interval(CAP as usize)
        .build()
        .unwrap();
    let (polls, _) = spawn_yielding(&runtime);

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
fn slow_polls_shrink_the_limit() {
    let target = Duration::from_millis(200);
    let runtime = Runtime::builder()
        .tick_interval(target)
        .event_interval(CAP as usize)
        .build()
        .unwrap();
    let (polls, cost) = spawn_yielding(&runtime);
    let tick = || {
        assert!(runtime.run());
        polls.replace(0)
    };

    while tick() < CAP {}

    // The clock is read after 8 polls, which ends this tick before the cap.
    cost.set(target / 8);
    assert_eq!(tick(), 8);
    assert!(tick() < 8);

    // The limit recovers once the polls are cheap again.
    cost.set(Duration::ZERO);
    while tick() < CAP {}
}

#[cfg(all(unix, feature = "time"))]
#[test]
fn yielding_task_does_not_hold_back_events() {
    use std::{
        io::Write,
        os::{fd::AsRawFd, unix::net::UnixStream},
    };

    use compio_driver::op::{Recv, RecvFlags};

    let runtime = Runtime::builder()
        .tick_interval(Duration::from_millis(1))
        .build()
        .unwrap();
    let (polls, cost) = spawn_yielding(&runtime);
    cost.set(Duration::from_millis(2));

    runtime.block_on(async {
        // Each wait would take the 61 polls of a full tick without the target.
        compio_runtime::time::sleep(Duration::from_millis(1)).await;
        let timer = polls.replace(0);
        assert!(timer < 8, "the timer waited for {timer} polls");

        let (mut tx, rx) = UnixStream::pair().unwrap();
        runtime.attach(rx.as_raw_fd()).unwrap();
        tx.write_all(b"ping").unwrap();
        let recv = Recv::new(rx, Vec::with_capacity(4), RecvFlags::empty());
        assert_eq!(compio_runtime::submit(recv).await.0.unwrap(), 4);
        let socket = polls.get();
        assert!(socket < 8, "the socket waited for {socket} polls");
    });
}
