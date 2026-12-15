use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::mpsc,
    time::Duration,
};

use compio_buf::BufResult;
use compio_driver::{Key, OpCode, Proactor, PushEntry, op::Asyncify};

fn take_key<T: OpCode, R>(res: PushEntry<Key<T>, R>) -> Key<T> {
    match res {
        PushEntry::Pending(key) => key,
        PushEntry::Ready(_) => {
            unreachable!()
        }
    }
}

fn wait_for<T: OpCode>(driver: &mut Proactor, mut key: Key<T>) -> BufResult<usize, T> {
    loop {
        _ = driver.poll(Some(Duration::from_millis(1)));
        match driver.pop(key) {
            PushEntry::Pending(k) => key = k,
            PushEntry::Ready(res) => break res,
        }
    }
}

#[test]
fn panic() {
    let mut driver = Proactor::builder().thread_pool_limit(1).build().unwrap();

    // make panicking less noisy
    std::panic::set_hook(Box::new(|_| {}));

    let a = take_key(driver.push(Asyncify::new(|| -> BufResult<usize, ()> {
        panic!("this should not blow up driver's thread pool");
    })));
    let b = take_key(driver.push(Asyncify::new(|| BufResult(Ok(1), ()))));

    let res_b = wait_for(&mut driver, b);
    let res_a = catch_unwind(AssertUnwindSafe(|| wait_for(&mut driver, a)));

    _ = std::panic::take_hook(); // restore to default hook

    assert!(res_b.0.is_ok_and(|res| res == 1));
    assert!(res_a.is_err());
}

#[test]
#[should_panic(expected = "the thread pool is needed but no worker thread is running")]
fn disable() {
    let mut driver = Proactor::builder().thread_pool_limit(0).build().unwrap();

    match driver.push(Asyncify::new(|| -> BufResult<usize, ()> {
        panic!("the asyncify operation should not be executed when the thread pool is disabled");
    })) {
        PushEntry::Pending(_) => {}
        PushEntry::Ready(_) => {
            unreachable!()
        }
    }

    driver.poll(None).unwrap();
}

#[test]
fn small_pool() {
    let mut driver = Proactor::builder().thread_pool_limit(1).build().unwrap();
    let (release, blocked) = mpsc::channel();
    let a = take_key(driver.push(Asyncify::new(move || {
        blocked
            .recv_timeout(Duration::from_secs(2))
            .expect("submission must not wait for the occupied worker");
        BufResult(Ok(1), ())
    })));
    let b = take_key(driver.push(Asyncify::new(|| BufResult(Ok(2), ()))));
    release.send(()).unwrap();

    assert_eq!(wait_for(&mut driver, a).0.unwrap(), 1);
    assert_eq!(wait_for(&mut driver, b).0.unwrap(), 2);
}
