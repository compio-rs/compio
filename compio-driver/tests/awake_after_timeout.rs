//! A poll that times out still leaves the driver awake, so a wake from the
//! tasks that run next does not write the driver's eventfd.
#![cfg(io_uring)]

use std::{fs, io, time::Duration};

use compio_driver::Proactor;

/// The eventfds open in this process, as fd numbers.
fn eventfds() -> Vec<String> {
    fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let target = fs::read_link(entry.path()).ok()?;
            (target.to_str()? == "anon_inode:[eventfd]")
                .then(|| entry.file_name().into_string().unwrap())
        })
        .collect()
}

fn eventfd_count(fd: &str) -> u64 {
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{fd}")).unwrap();
    let count = info
        .lines()
        .find_map(|line| line.strip_prefix("eventfd-count:"))
        .unwrap()
        .trim();
    u64::from_str_radix(count, 16).unwrap()
}

#[test]
fn awake_after_timed_out_poll() {
    let before = eventfds();
    let Ok(mut driver) = Proactor::new() else {
        eprintln!("io_uring unavailable, skipping");
        return;
    };
    if !driver.driver_type().is_iouring() {
        eprintln!("not io_uring, skipping");
        return;
    }
    let new: Vec<_> = eventfds()
        .into_iter()
        .filter(|fd| !before.contains(fd))
        .collect();
    let [notifier] = new.as_slice() else {
        panic!("expected one new eventfd, found {new:?}");
    };

    let err = driver.poll(Some(Duration::from_millis(1))).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);

    driver.waker().wake();
    assert_eq!(eventfd_count(notifier), 0);
}
