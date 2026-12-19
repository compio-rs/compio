use std::{io, task::Poll, time::Duration};

use windows_sys::Win32::System::IO::OVERLAPPED;

use super::super::CancelOnDrop;
use crate::{OpCode, Proactor, PushEntry};

struct Pend;

unsafe impl OpCode for Pend {
    type Control = ();

    unsafe fn operate(&mut self, _: &mut (), _: *mut OVERLAPPED) -> Poll<io::Result<usize>> {
        Poll::Pending
    }
}

#[test]
fn reap_pending_releases_all_completed_operations() {
    let mut proactor = Proactor::builder().build().unwrap();
    let keys: Vec<_> = (0..100)
        .map(|_| match proactor.push(Pend) {
            PushEntry::Pending(key) => key,
            PushEntry::Ready(_) => unreachable!(),
        })
        .collect();
    assert_eq!(proactor.driver.in_flight.len(), 100);
    for &optr in &proactor.driver.in_flight {
        proactor.driver.port().post_raw(optr).unwrap();
    }

    assert_eq!(proactor.driver.reap_pending(), 0);
    drop(keys);
}

fn proactor_with_seventeen_completions() -> Proactor {
    let proactor = Proactor::builder().build().unwrap();
    let notify = &proactor.driver.notify;
    for _ in 0..17 {
        notify.port.post_raw(&notify.overlapped).unwrap();
    }
    proactor
}

#[test]
fn immediate_poll_dequeues_at_most_sixteen_completions() {
    let mut proactor = proactor_with_seventeen_completions();

    proactor.poll(Some(Duration::ZERO)).unwrap();
    let remaining = proactor
        .driver
        .port()
        .poll(Some(Duration::ZERO))
        .unwrap()
        .count();
    assert_eq!(remaining, 1);
}

#[test]
fn blocking_poll_dequeues_more_than_sixteen_completions() {
    for timeout in [Some(Duration::from_millis(1)), None] {
        let mut proactor = proactor_with_seventeen_completions();

        proactor.poll(timeout).unwrap();
        let err = proactor
            .driver
            .port()
            .poll(Some(Duration::ZERO))
            .map(Iterator::count)
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "timeout {timeout:?}");
    }
}
