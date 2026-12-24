use std::io;

use compio_buf::{IoBufMut, IoBufMutExt};
use compio_driver::{FixedPool, ProactorBuilder};

fn slots(count: u16) -> FixedPool {
    FixedPool::builder()
        .count(count)
        .buffer_len(64)
        .build()
        .unwrap()
}

#[test]
fn fixed_slots_are_exclusive_and_recycled() {
    let mut driver = ProactorBuilder::new()
        .fixed_pool(FixedPool::builder().count(3).buffer_len(64))
        .build()
        .unwrap();
    let mut first = driver.try_fixed_buf().unwrap().unwrap();
    let second = driver.try_fixed_buf().unwrap().unwrap();
    assert_eq!(
        driver.register_pool(slots(1)).unwrap_err().kind(),
        io::ErrorKind::ResourceBusy
    );
    let third = driver.try_fixed_buf().unwrap().unwrap();
    assert!(driver.try_fixed_buf().unwrap().is_none());
    assert_eq!(first.buf_capacity(), 64);
    first.extend_from_slice(b"hello").unwrap();
    assert!(first.reserve(60).is_err());
    assert!(first.reserve_exact(60).is_err());
    let index = first.index();
    assert_ne!(index, second.index());
    assert_ne!(index, third.index());
    let ptr = first.as_ptr();
    drop(first);
    let recycled = driver.try_fixed_buf().unwrap().unwrap();
    assert_eq!(recycled.index(), index);
    assert_eq!(recycled.as_ptr(), ptr);
    assert!(recycled.is_empty());
}

#[test]
fn waking_a_waiter_can_return_another_slot() {
    use std::{
        cell::Cell,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        task::{Wake, Waker},
    };

    use compio_driver::{FixedRef, PushEntry};

    thread_local! {
        static HELD: Cell<Option<FixedRef>> = const { Cell::new(None) };
    }

    struct Release(AtomicUsize);

    impl Wake for Release {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
            drop(HELD.take());
        }
    }

    let mut driver = ProactorBuilder::new().build().unwrap();
    let release = Arc::new(Release(AtomicUsize::new(0)));
    let waker = Waker::from(release.clone());
    assert_eq!(
        driver.fixed_buf(&waker).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    driver.register_pool(slots(2)).unwrap();
    let first = driver.fixed_buf(&waker).unwrap().take_ready().unwrap();
    HELD.set(Some(driver.try_fixed_buf().unwrap().unwrap()));

    let PushEntry::Pending(a) = driver.fixed_buf(Waker::noop()).unwrap() else {
        panic!("both slots are in use");
    };
    let PushEntry::Pending(a) = a.poll(&waker).unwrap() else {
        panic!("replacing the waker must not take a slot");
    };
    let PushEntry::Pending(b) = driver.fixed_buf(&waker).unwrap() else {
        panic!("both slots are in use");
    };
    assert_eq!(release.0.load(Ordering::Relaxed), 0);
    drop(first);
    assert_eq!(release.0.load(Ordering::Relaxed), 2);
    let a = a.poll(&waker).unwrap().take_ready().unwrap();
    let b = b.poll(&waker).unwrap().take_ready().unwrap();
    assert_ne!(a.index(), b.index());
}

#[test]
fn lazy_pool_releases_only_idle_slots_on_shutdown() {
    use std::{
        mem::MaybeUninit,
        ptr::NonNull,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use compio_driver::{BoxAllocator, BufferAllocator};

    static LIVE: AtomicUsize = AtomicUsize::new(0);
    struct CountingAllocator;
    impl BufferAllocator for CountingAllocator {
        fn allocate(len: u32) -> NonNull<MaybeUninit<u8>> {
            LIVE.fetch_add(1, Ordering::Relaxed);
            BoxAllocator::allocate(len)
        }

        unsafe fn deallocate(ptr: NonNull<MaybeUninit<u8>>, len: u32) {
            LIVE.fetch_sub(1, Ordering::Relaxed);
            unsafe { BoxAllocator::deallocate(ptr, len) }
        }
    }

    let mut driver = ProactorBuilder::new()
        .fixed_pool(
            FixedPool::builder()
                .count(3)
                .allocator::<CountingAllocator>(),
        )
        .build()
        .unwrap();
    assert_eq!(
        driver.register_pool(slots(1)).unwrap_err().kind(),
        io::ErrorKind::ResourceBusy
    );
    assert_eq!(LIVE.load(Ordering::Relaxed), 0);
    let mut buf = driver.try_fixed_buf().unwrap().unwrap();
    assert_eq!(LIVE.load(Ordering::Relaxed), 3);
    let second = driver.try_fixed_buf().unwrap().unwrap();
    let third = driver.try_fixed_buf().unwrap().unwrap();
    assert!(driver.try_fixed_buf().unwrap().is_none());
    drop(second);
    buf.extend_from_slice(b"held").unwrap();
    assert_eq!(LIVE.load(Ordering::Relaxed), 3);
    drop(driver);
    assert_eq!(LIVE.load(Ordering::Relaxed), 2);
    drop(third);
    assert_eq!(LIVE.load(Ordering::Relaxed), 1);
    assert_eq!(&*buf, b"held");
    drop(buf);
    assert_eq!(LIVE.load(Ordering::Relaxed), 0);
}

#[test]
fn invalid_configuration_fails_on_each_access() {
    let mut driver = ProactorBuilder::new()
        .fixed_pool(FixedPool::builder().count(0))
        .build()
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            driver.try_fixed_buf().unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}

#[test]
fn empty_slots_are_invalid() {
    assert_eq!(
        FixedPool::builder().count(0).build().unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(
        FixedPool::builder()
            .buffer_len(0)
            .build()
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
}

cfg_select! {
    unix => {
        mod unix {
            use std::{
                io::{Read, Write},
                os::unix::net::UnixStream,
                time::Duration,
            };

            use compio_buf::{BufResult, IntoInner, IoBufExt, SetLenExt};
            use compio_driver::{
                OpCode, Proactor, PushEntry,
                op::{ReadFixed, WriteFixed},
            };

            use super::*;

            fn run<O: OpCode + 'static>(driver: &mut Proactor, op: O) -> BufResult<usize, O> {
                let mut entry = driver.push(op);
                loop {
                    match entry {
                        PushEntry::Ready(res) => return res,
                        PushEntry::Pending(key) => {
                            driver.poll(Some(Duration::from_secs(2))).unwrap();
                            entry = driver.pop(key);
                        }
                    }
                }
            }

            fn round_trip(mut driver: Proactor) {
                driver.register_pool(slots(2)).unwrap();
                let _first = driver.try_fixed_buf().unwrap().unwrap();
                let mut buf = driver.try_fixed_buf().unwrap().unwrap();
                assert_eq!(buf.index(), 1);
                buf.extend_from_slice(b"ab").unwrap();
                let (socket, mut peer) = UnixStream::pair().unwrap();
                socket.set_nonblocking(true).unwrap();
                peer.write_all(b"cdef").unwrap();
                let op = ReadFixed::new(socket.try_clone().unwrap(), buf.uninit().slice(..3));
                let mut other = ProactorBuilder::new().build().unwrap();
                other.register_pool(slots(2)).unwrap();
                let BufResult(err, op) = other.push(op).take_ready().unwrap();
                assert_eq!(err.unwrap_err().kind(), io::ErrorKind::InvalidInput);
                let (n, mut view) = run(&mut driver, op).into_inner().unwrap();
                assert_eq!(n, 3);
                // SAFETY: The completed read initialized exactly n bytes of the
                // view.
                unsafe { view.advance_to(n) };
                let buf = view.into_inner().into_inner();
                assert_eq!(&*buf, b"abcde");
                let (n, view) = run(&mut driver, WriteFixed::new(socket, buf.slice(1..4)))
                    .into_inner()
                    .unwrap();
                assert_eq!(n, 3);
                let mut out = [0; 3];
                peer.read_exact(&mut out).unwrap();
                assert_eq!(&out, b"bcd");
                drop(view);
                assert_eq!(driver.try_fixed_buf().unwrap().unwrap().index(), 1);
            }

            #[test]
            fn fixed_views_and_pool_identity() {
                round_trip(ProactorBuilder::new().build().unwrap());
            }

            cfg_select! {
                fusion => {
                    #[test]
                    fn polling_fallback_in_fusion() {
                        round_trip(
                            ProactorBuilder::new()
                                .driver_type(compio_driver::DriverType::Poll)
                                .build()
                                .unwrap(),
                        );
                    }
                }
                _ => {}
            }

            cfg_select! {
                io_uring => {
                    #[test]
                    fn shutdown_with_pending_fixed_read() {
                        use compio_driver::SharedFd;

                        let mut driver = ProactorBuilder::new().build().unwrap();
                        if !driver.driver_type().is_iouring() {
                            return;
                        }
                        let (socket, _peer) = UnixStream::pair().unwrap();
                        let socket = SharedFd::new(socket);
                        driver.register_pool(slots(1)).unwrap();
                        let buf = driver.try_fixed_buf().unwrap().unwrap();
                        let op = ReadFixed::new(socket.clone(), buf);
                        let PushEntry::Pending(_) = driver.push(op) else {
                            panic!("idle read must be pending");
                        };
                        driver.flush();
                        assert!(driver.try_fixed_buf().unwrap().is_none());
                        drop(driver);
                        assert!(socket.try_unwrap().is_ok(), "pending read was not released");
                    }
                }
                _ => {}
            }
        }
    }
    _ => {}
}
