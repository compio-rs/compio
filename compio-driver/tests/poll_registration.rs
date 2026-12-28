//! Regression tests for how the poll driver registers fds with the poller.

#![cfg(polling)]

use std::{
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::net::UnixStream},
    task::Poll,
    time::{Duration, Instant},
};

use compio_buf::BufResult;
use compio_driver::{
    Decision, DriverType, Key, OpCode, OpType, PollOpCode, Proactor, PushEntry, WaitArg,
};

fn poll_driver() -> Proactor {
    Proactor::builder()
        .driver_type(DriverType::Poll)
        .build()
        .unwrap()
}

fn wait<T: OpCode>(driver: &mut Proactor, mut key: Key<T>) -> BufResult<usize, T> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "op stalled");
        match driver.poll(Some(Duration::from_millis(100))) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {}
            Err(e) => panic!("poll failed: {e}"),
        }
        match driver.pop(key) {
            PushEntry::Pending(k) => key = k,
            PushEntry::Ready(res) => return res,
        }
    }
}

fn nonblocking_pair() -> (UnixStream, UnixStream) {
    let (a, b) = UnixStream::pair().unwrap();
    a.set_nonblocking(true).unwrap();
    b.set_nonblocking(true).unwrap();
    (a, b)
}

/// Reads a byte from each of two fds, waiting for both like `Splice` does.
struct ReadBoth([UnixStream; 2]);

unsafe impl PollOpCode for ReadBoth {
    type Control = ();

    fn pre_submit(&mut self, _: &mut Self::Control) -> io::Result<Decision> {
        Ok(Decision::wait_for_many(
            self.0.each_ref().map(|s| WaitArg::readable(s.as_raw_fd())),
        ))
    }

    fn op_type(&mut self, _: &mut Self::Control) -> Option<OpType> {
        Some(OpType::multi_fd(self.0.each_ref().map(|s| s.as_raw_fd())))
    }

    fn operate(&mut self, _: &mut Self::Control) -> Poll<io::Result<usize>> {
        let mut byte = [0];
        for s in &mut self.0 {
            if let Err(e) = s.read(&mut byte) {
                return Poll::Ready(Err(e));
            }
        }
        Poll::Ready(Ok(2))
    }
}

#[cfg(fusion)]
unsafe impl compio_driver::IourOpCode for ReadBoth {
    type Control = ();

    fn create_entry(&mut self, _: &mut Self::Control) -> compio_driver::OpEntry {
        unreachable!("only the poll driver runs this op")
    }
}

#[test]
fn multi_fd_op_with_second_fd_ready_first() {
    let mut driver = poll_driver();

    let (a, mut a_peer) = nonblocking_pair();
    let (b, mut b_peer) = nonblocking_pair();
    let key = match driver.push(ReadBoth([a, b])) {
        PushEntry::Pending(key) => key,
        PushEntry::Ready(_) => unreachable!("ReadBoth always waits"),
    };

    // Make `b` ready and let the driver handle it before `a` is.
    b_peer.write_all(&[0]).unwrap();
    let _ = driver.poll(Some(Duration::from_millis(100)));

    a_peer.write_all(&[0]).unwrap();
    assert_eq!(wait(&mut driver, key).0.unwrap(), 2);
}
