use std::io::{self, IoSliceMut};

use compio_driver::Proactor;

#[cfg(not(io_uring))]
#[test]
fn register_buffers_unsupported() {
    let driver = Proactor::new().unwrap();
    let mut buf = [0u8; 64];
    // SAFETY: `Unsupported` returns without registering anything.
    let res = unsafe { driver.register_buffers(&[IoSliceMut::new(&mut buf)]) };
    assert_eq!(res.unwrap_err().kind(), io::ErrorKind::Unsupported);
    assert_eq!(
        driver.unregister_buffers().unwrap_err().kind(),
        io::ErrorKind::Unsupported
    );
}

#[cfg(io_uring)]
mod iour {
    use std::{
        io::Read,
        mem::MaybeUninit,
        net::{TcpListener, TcpStream},
        os::fd::AsRawFd,
        ptr::NonNull,
    };

    use compio_buf::{BufResult, IntoInner, IoBuf, IoBufMut, SetLen};
    use compio_driver::{
        OpCode, PushEntry, SharedFd,
        op::{ReadFixedAt, SendVectoredZcFixed, SendZcFixed, WriteFixedAt},
    };
    use rustix::net::SendFlags;

    use super::*;

    /// A zeroed heap region of `len` bytes that frees itself on drop.
    ///
    /// Declare `Region` before `Proactor` so `Proactor` drops first, closing
    /// the ring and releasing kernel page pins before the allocation is freed.
    struct Region {
        ptr: NonNull<u8>,
        len: usize,
    }

    impl Region {
        fn new(len: usize) -> Self {
            let ptr = Box::into_raw(vec![0u8; len].into_boxed_slice()).cast::<u8>();
            Self {
                ptr: NonNull::new(ptr).unwrap(),
                len,
            }
        }

        /// Registers `self` as buffer 0 on `driver`.
        ///
        /// # Safety
        ///
        /// `self` must remain alive until `driver` unregisters its buffers or
        /// drops.
        unsafe fn register(&mut self, driver: &Proactor) {
            unsafe { self.try_register(driver) }.unwrap();
        }

        /// Attempts to register `self` as buffer 0 on `driver`.
        ///
        /// # Safety
        ///
        /// If registration succeeds, `self` must remain alive until `driver`
        /// unregisters its buffers or drops.
        unsafe fn try_register(&mut self, driver: &Proactor) -> io::Result<()> {
            let slice = unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) };
            unsafe { driver.register_buffers(&[IoSliceMut::new(slice)]) }
        }

        fn write(&mut self, offset: usize, data: &[u8]) {
            assert!(offset + data.len() <= self.len);
            // SAFETY: `offset..offset + data.len()` lies inside `self.len`, and
            // `&mut self` guarantees exclusive access on the Rust side.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    data.as_ptr(),
                    self.ptr.as_ptr().add(offset),
                    data.len(),
                );
            }
        }

        /// Sub-slice `offset..offset + len` of this region for an operation.
        ///
        /// # Safety
        ///
        /// The returned [`Part`] must not outlive `self` and must not alias any
        /// concurrent mutable access to the same range.
        unsafe fn part(&self, offset: usize, len: usize) -> Part {
            assert!(offset + len <= self.len);
            Part {
                ptr: unsafe { self.ptr.add(offset) },
                len,
            }
        }
    }

    impl Drop for Region {
        fn drop(&mut self) {
            // SAFETY: `self.ptr` and `self.len` came from `Box::into_raw` in
            // `Region::new`, and every operation and registration on this
            // region has ended before `Region` drops.
            unsafe {
                drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
                    self.ptr.as_ptr(),
                    self.len,
                )));
            }
        }
    }

    struct Part {
        ptr: NonNull<u8>,
        len: usize,
    }

    impl IoBuf for Part {
        fn as_init(&self) -> &[u8] {
            // SAFETY: `Region` zero-initialized all `len` bytes and outlives
            // this `Part`.
            unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
        }
    }

    impl SetLen for Part {
        unsafe fn set_len(&mut self, _: usize) {}
    }

    impl IoBufMut for Part {
        unsafe fn as_uninit(&mut self) -> &mut [MaybeUninit<u8>] {
            // SAFETY: `Region` owns `len` writable bytes and outlives this
            // `Part`, which has exclusive access to this sub-range.
            unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr().cast(), self.len) }
        }
    }

    /// A proactor on io-uring, or `None` when the kernel refused it and the
    /// fused driver fell back to polling, where registering is unsupported.
    fn iouring() -> Option<Proactor> {
        let driver = Proactor::new().unwrap();
        if driver.driver_type().is_iouring() {
            return Some(driver);
        }
        let mut buf = [0u8; 64];
        // SAFETY: `Unsupported` returns without registering anything.
        let res = unsafe { driver.register_buffers(&[IoSliceMut::new(&mut buf)]) };
        assert_eq!(res.unwrap_err().kind(), io::ErrorKind::Unsupported);
        eprintln!("Current driver does not support registered buffers, skipping test");
        None
    }

    fn wait<O: OpCode + 'static>(driver: &mut Proactor, op: O) -> BufResult<usize, O> {
        match driver.push(op) {
            PushEntry::Ready(res) => res,
            PushEntry::Pending(mut key) => loop {
                driver.poll(None).unwrap();
                match driver.pop(key) {
                    PushEntry::Pending(k) => key = k,
                    PushEntry::Ready(res) => break res,
                }
            },
        }
    }

    /// Waits for a zerocopy send and its notification, and returns what the
    /// send itself completed with.
    fn wait_zc<O: OpCode + 'static>(driver: &mut Proactor, op: O) -> io::Result<usize> {
        let mut key = match driver.push(op) {
            PushEntry::Ready(BufResult(res, _)) => return res,
            PushEntry::Pending(key) => key,
        };
        let mut sent = None;
        loop {
            driver.poll(None).unwrap();
            if let Some(BufResult(res, _)) = driver.pop_multishot(&key) {
                sent = Some(res);
            }
            match driver.pop(key) {
                PushEntry::Pending(k) => key = k,
                PushEntry::Ready(BufResult(res, _)) => break sent.unwrap_or(res),
            }
        }
    }

    /// A connected socket the driver sends on, and the peer's end.
    fn connected(driver: &mut Proactor) -> (SharedFd<socket2::Socket>, TcpStream) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let (peer, _) = server.accept().unwrap();
        let stream = SharedFd::new(socket2::Socket::from(stream));
        driver.attach(stream.as_raw_fd()).unwrap();
        (stream, peer)
    }

    #[test]
    fn register_unregister() {
        let mut reg1 = Region::new(4096);
        let mut reg2 = Region::new(4096);
        let mut reg3 = Region::new(4096);
        let Some(driver) = iouring() else { return };
        // SAFETY: `reg1`, `reg2`, and `reg3` are declared before `driver` and
        // outlive it.
        unsafe { reg1.register(&driver) };
        // A ring holds one table.
        let again = unsafe { reg2.try_register(&driver) };
        assert_eq!(again.unwrap_err().raw_os_error(), Some(libc::EBUSY));
        driver.unregister_buffers().unwrap();
        unsafe { reg3.register(&driver) };
        driver.unregister_buffers().unwrap();
    }

    #[test]
    fn read_fixed() {
        let expected = std::fs::read("Cargo.toml").unwrap();
        let mut reg = Region::new(expected.len() + 4096);
        let Some(mut driver) = iouring() else { return };
        // SAFETY: `reg` is declared before `driver` and outlives it.
        unsafe { reg.register(&driver) };

        let file = SharedFd::new(std::fs::File::open("Cargo.toml").unwrap());
        driver.attach(file.as_raw_fd()).unwrap();
        // SAFETY: `target` is dropped before `reg` and nothing else accesses
        // this range meanwhile.
        let target = unsafe { reg.part(4096, expected.len()) };
        let BufResult(res, op) = wait(&mut driver, ReadFixedAt::new(file, 0, target, 0));
        assert_eq!(res.unwrap(), expected.len());
        assert_eq!(op.into_inner().as_init(), &expected[..]);
    }

    #[test]
    fn read_fixed_outside_the_buffer() {
        let mut reg = Region::new(4096);
        let Some(mut driver) = iouring() else { return };
        // SAFETY: `reg` is declared before `driver` and outlives it.
        unsafe { reg.register(&driver) };
        let file = SharedFd::new(std::fs::File::open("Cargo.toml").unwrap());
        driver.attach(file.as_raw_fd()).unwrap();
        // Memory the table does not hold: the kernel refuses it.
        let BufResult(res, _) = wait(&mut driver, ReadFixedAt::new(file, 0, vec![0u8; 64], 0));
        assert_eq!(res.unwrap_err().raw_os_error(), Some(libc::EFAULT));
    }

    #[test]
    fn write_fixed() {
        let expected = std::fs::read("Cargo.toml").unwrap();
        let mut reg = Region::new(expected.len() + 4096);
        let Some(mut driver) = iouring() else { return };
        // SAFETY: `reg` is declared before `driver` and outlives it.
        unsafe { reg.register(&driver) };
        reg.write(4096, &expected);

        let (file, path) = tempfile::NamedTempFile::new().unwrap().into_parts();
        let file = SharedFd::new(file);
        driver.attach(file.as_raw_fd()).unwrap();
        // SAFETY: `source` is dropped before `reg`.
        let source = unsafe { reg.part(4096, expected.len()) };
        let BufResult(res, op) = wait(&mut driver, WriteFixedAt::new(file, 0, source, 0));
        assert_eq!(res.unwrap(), expected.len());
        assert_eq!(op.into_inner().as_init(), &expected[..]);
        assert_eq!(std::fs::read(&path).unwrap(), expected);
    }

    #[test]
    fn write_fixed_outside_the_buffer() {
        let mut reg = Region::new(4096);
        let Some(mut driver) = iouring() else { return };
        // SAFETY: `reg` is declared before `driver` and outlives it.
        unsafe { reg.register(&driver) };
        let (file, _path) = tempfile::NamedTempFile::new().unwrap().into_parts();
        let file = SharedFd::new(file);
        driver.attach(file.as_raw_fd()).unwrap();
        // Memory the table does not hold: the kernel refuses it.
        let BufResult(res, _) = wait(&mut driver, WriteFixedAt::new(file, 0, vec![0u8; 64], 0));
        assert_eq!(res.unwrap_err().raw_os_error(), Some(libc::EFAULT));
    }

    #[test]
    fn send_zc_fixed() {
        let mut reg = Region::new(4096);
        let Some(mut driver) = iouring() else { return };
        // SAFETY: `reg` is declared before `driver` and outlives it.
        unsafe { reg.register(&driver) };
        reg.write(100, b"Hello world!");
        let (stream, mut peer) = connected(&mut driver);

        // SAFETY: `buf` is dropped before `reg`.
        let buf = unsafe { reg.part(100, 12) };
        let sent = wait_zc(
            &mut driver,
            SendZcFixed::new(stream, buf, 0, SendFlags::empty()),
        );
        assert_eq!(sent.unwrap(), 12);
        let mut received = [0; 12];
        peer.read_exact(&mut received).unwrap();
        assert_eq!(&received, b"Hello world!");
    }

    #[test]
    fn send_vectored_zc_fixed() {
        let mut reg = Region::new(8192);
        let Some(mut driver) = iouring() else { return };
        // SAFETY: `reg` is declared before `driver` and outlives it.
        unsafe { reg.register(&driver) };
        reg.write(0, b"Hello ");
        reg.write(5000, b"world!");
        let (stream, mut peer) = connected(&mut driver);

        // SAFETY: `bufs` is dropped before `reg`.
        let bufs = unsafe { [reg.part(0, 6), reg.part(5000, 6)] };
        let op = SendVectoredZcFixed::new(stream, bufs, 0, SendFlags::empty());
        match wait_zc(&mut driver, op) {
            // Before 6.15 the kernel takes no registered buffer on a vectored
            // zerocopy send, and says so before sending anything.
            Err(e) if e.raw_os_error() == Some(libc::EINVAL) => {
                eprintln!("Kernel does not support vectored registered buffers, skipping test");
                return;
            }
            sent => assert_eq!(sent.unwrap(), 12),
        }
        let mut received = [0; 12];
        peer.read_exact(&mut received).unwrap();
        assert_eq!(&received, b"Hello world!");
    }
}
