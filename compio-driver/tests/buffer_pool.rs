use std::num::NonZeroU16;

use compio_buf::BufResult;
use compio_driver::{
    AsRawFd, OpCode, Proactor, ProactorBuilder, PushEntry, ResultTakeBuffer, SharedFd,
    op::ReadManagedAt,
};

#[cfg(not(unix))]
fn build_proactor(num_bufs: u16, buf_len: usize) -> Proactor {
    ProactorBuilder::new()
        .buffer_pool_size(NonZeroU16::new(num_bufs).unwrap())
        .buffer_pool_buffer_len(buf_len)
        .build()
        .unwrap()
}

#[cfg(unix)]
fn build_proactor(num_bufs: u16, buf_len: usize) -> Proactor {
    use std::{mem::MaybeUninit, num::NonZeroUsize, ptr::NonNull};

    use compio_driver::{BufferAllocator, DriverType};
    use nix::sys::mman::{self, MapFlags, ProtFlags};

    struct MmapAllocator;

    impl BufferAllocator for MmapAllocator {
        fn allocate(len: u32) -> NonNull<MaybeUninit<u8>> {
            let size = NonZeroUsize::new(len as usize).expect("Cannot allocate zero-sized buffer");
            let prot = ProtFlags::PROT_READ | ProtFlags::PROT_WRITE;
            let flags = MapFlags::MAP_PRIVATE | MapFlags::MAP_ANONYMOUS;
            unsafe { mman::mmap_anonymous(None, size, prot, flags) }
                .expect("mmap failed")
                .cast::<MaybeUninit<u8>>()
        }

        unsafe fn deallocate(ptr: NonNull<MaybeUninit<u8>>, len: u32) {
            unsafe { mman::munmap(ptr.cast(), len as usize) }.expect("munmap failed");
        }
    }

    ProactorBuilder::new()
        .driver_type(DriverType::Poll)
        .buffer_pool_allocator::<MmapAllocator>()
        .buffer_pool_size(NonZeroU16::new(num_bufs).unwrap())
        .buffer_pool_buffer_len(buf_len)
        .build()
        .unwrap()
}

fn push_and_wait<O: OpCode + 'static>(driver: &mut Proactor, op: O) -> BufResult<usize, O> {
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

#[cfg(any(not(target_os = "linux"), feature = "polling"))]
#[test]
fn buffer_pool_pop_and_use() {
    use compio_buf::{IoBuf, IoBufMut, SetLen};

    let mut driver = build_proactor(4, 4096);

    let pool = driver.buffer_pool().unwrap();
    let mut buf = pool.pop().unwrap();

    let data = b"hello compio";
    let uninit = unsafe { buf.as_uninit() };
    uninit[..data.len()]
        .copy_from_slice(unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), data.len()) });
    unsafe { buf.set_len(data.len()) };

    assert_eq!(buf.as_init(), data);
}

#[test]
fn buffer_pool_multiple_buffers() {
    use compio_buf::IoBufMut;

    let mut driver = build_proactor(4, 4096);

    if driver.driver_type().is_iouring() {
        return;
    }

    let pool = driver.buffer_pool().unwrap();

    let mut buf1 = pool.pop().unwrap();
    let mut buf2 = pool.pop().unwrap();

    let p1 = unsafe { buf1.as_uninit() }.as_ptr();
    let p2 = unsafe { buf2.as_uninit() }.as_ptr();
    assert_ne!(p1, p2);

    drop(buf1);
    drop(buf2);

    let _buf3 = pool.pop().unwrap();
}

#[test]
fn buffer_pool_managed_read() {
    #[cfg(windows)]
    use std::os::windows::fs::OpenOptionsExt;

    let mut driver = build_proactor(4, 8192);

    #[cfg(not(windows))]
    let file = std::fs::File::open("Cargo.toml").unwrap();
    #[cfg(windows)]
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED)
        .open("Cargo.toml")
        .unwrap();

    let fd = SharedFd::new(file);
    driver.attach(fd.as_raw_fd()).unwrap();

    let pool = driver.buffer_pool().unwrap();

    let op = ReadManagedAt::new(fd.clone(), 0, &pool, 1024).unwrap();
    let res = push_and_wait(&mut driver, op);

    let buffer = unsafe { res.take_buffer() }.unwrap().unwrap();
    let content = std::str::from_utf8(&buffer).unwrap();
    assert!(
        content.starts_with("[package]"),
        "unexpected content: {content:?}"
    );

    drop(buffer);
}

#[cfg(any(not(target_os = "linux"), feature = "polling"))]
#[test]
fn buffer_pool_buffer_capacity() {
    use compio_buf::IoBufMut;

    let mut driver = build_proactor(2, 8192);

    let pool = driver.buffer_pool().unwrap();

    let mut buf = pool.pop().unwrap().with_capacity(128);
    assert_eq!(unsafe { buf.as_uninit() }.len(), 128);
}

#[cfg(any(not(target_os = "linux"), feature = "polling"))]
#[test]
fn buffer_pool_recycle() {
    let mut driver = build_proactor(1, 4096);

    let pool = driver.buffer_pool().unwrap();

    let buf = pool.pop().unwrap();
    assert!(pool.pop().is_err());
    drop(buf);

    let buf = pool.pop().unwrap();
    drop(driver);
    drop(pool);
    drop(buf);
}

#[cfg(io_uring)]
#[test]
fn buffer_pool_init_error_deallocates_buffers() {
    use std::{
        alloc::{Layout, alloc, dealloc},
        mem::MaybeUninit,
        ptr::NonNull,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use compio_driver::BufferAllocator;

    static ALLOCATED: AtomicUsize = AtomicUsize::new(0);
    static DEALLOCATED: AtomicUsize = AtomicUsize::new(0);

    struct CountingAllocator;

    impl BufferAllocator for CountingAllocator {
        fn allocate(len: u32) -> NonNull<MaybeUninit<u8>> {
            ALLOCATED.fetch_add(1, Ordering::Relaxed);
            let layout = Layout::array::<MaybeUninit<u8>>(len as usize).unwrap();
            let ptr = unsafe { alloc(layout) };
            NonNull::new(ptr).expect("allocation failed").cast()
        }

        unsafe fn deallocate(ptr: NonNull<MaybeUninit<u8>>, len: u32) {
            DEALLOCATED.fetch_add(1, Ordering::Relaxed);
            let layout = Layout::array::<MaybeUninit<u8>>(len as usize).unwrap();
            unsafe { dealloc(ptr.as_ptr().cast(), layout) };
        }
    }

    let mut driver = ProactorBuilder::new()
        .buffer_pool_allocator::<CountingAllocator>()
        .buffer_pool_size(NonZeroU16::new(4).unwrap())
        .buffer_pool_buffer_len(4096)
        .buffer_pool_flag(u16::MAX)
        .build()
        .unwrap();
    if !driver.driver_type().is_iouring() {
        return;
    }

    let err = driver.buffer_pool().unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{err}");
    assert_eq!(ALLOCATED.load(Ordering::Relaxed), 4);
    assert_eq!(DEALLOCATED.load(Ordering::Relaxed), 4);
}

#[test]
fn buffer_pool_size_overflow_returns_invalid_input() {
    let mut driver = ProactorBuilder::new()
        .buffer_pool_size(NonZeroU16::new(32769).unwrap())
        .buffer_pool_buffer_len(64)
        .build()
        .unwrap();
    let err = driver.buffer_pool().unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{err}");
}

#[test]
fn buffer_ref_set_capacity_ignores_oversized_and_zero() {
    use compio_buf::{IoBuf, IoBufMut, SetLen};

    let mut driver = ProactorBuilder::new()
        .buffer_pool_size(NonZeroU16::new(2).unwrap())
        .buffer_pool_buffer_len(128)
        .build()
        .unwrap();
    let pool = driver.buffer_pool().unwrap();
    let mut buf = pool.take(0).unwrap().unwrap();

    let data = b"test";
    unsafe {
        buf.as_uninit()[..data.len()]
            .copy_from_slice(std::slice::from_raw_parts(data.as_ptr().cast(), data.len()));
        buf.set_len(data.len());
    }

    buf.set_capacity(0);
    assert_eq!(unsafe { buf.as_uninit() }.len(), 128);
    assert_eq!(buf.as_init(), data);

    buf.set_capacity(64);
    assert_eq!(unsafe { buf.as_uninit() }.len(), 64);
    assert_eq!(buf.as_init(), data);

    buf.set_capacity(256);
    assert_eq!(unsafe { buf.as_uninit() }.len(), 64);
    assert_eq!(buf.as_init(), data);

    #[cfg(target_pointer_width = "64")]
    {
        buf.set_capacity(1usize << 32);
        assert_eq!(unsafe { buf.as_uninit() }.len(), 64);
        assert_eq!(buf.as_init(), data);

        buf.set_capacity((1usize << 32) + 16);
        assert_eq!(unsafe { buf.as_uninit() }.len(), 64);
        assert_eq!(buf.as_init(), data);
    }
}

#[cfg(io_uring)]
#[test]
fn buffer_pool_drop_waits_for_inflight_managed_op() {
    use std::{
        mem::MaybeUninit,
        net::UdpSocket,
        ptr::NonNull,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use compio_driver::{
        AsFd, AsSocketState, BorrowedFd, BoxAllocator, BufferAllocator, DriverType, op::RecvManaged,
    };
    use rustix::net::RecvFlags;

    static STEP: AtomicUsize = AtomicUsize::new(0);
    static FIRST_DEALLOC_STEP: AtomicUsize = AtomicUsize::new(0);
    static DEALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
    static OP_DROP_STEP: AtomicUsize = AtomicUsize::new(0);

    struct OrderedAllocator;

    impl BufferAllocator for OrderedAllocator {
        fn allocate(len: u32) -> NonNull<MaybeUninit<u8>> {
            BoxAllocator::allocate(len)
        }

        unsafe fn deallocate(ptr: NonNull<MaybeUninit<u8>>, len: u32) {
            let step = STEP.fetch_add(1, Ordering::SeqCst) + 1;
            let _ =
                FIRST_DEALLOC_STEP.compare_exchange(0, step, Ordering::SeqCst, Ordering::SeqCst);
            DEALLOC_COUNT.fetch_add(1, Ordering::SeqCst);
            unsafe { BoxAllocator::deallocate(ptr, len) };
        }
    }

    struct DropProbe(UdpSocket);

    impl AsFd for DropProbe {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.0.as_fd()
        }
    }

    impl AsSocketState for DropProbe {}

    impl Drop for DropProbe {
        fn drop(&mut self) {
            let step = STEP.fetch_add(1, Ordering::SeqCst) + 1;
            OP_DROP_STEP.store(step, Ordering::SeqCst);
        }
    }

    let mut driver = ProactorBuilder::new()
        .driver_type(DriverType::IoUring)
        .buffer_pool_allocator::<OrderedAllocator>()
        .buffer_pool_size(NonZeroU16::new(2).unwrap())
        .buffer_pool_buffer_len(256)
        .build()
        .unwrap();
    if !driver.driver_type().is_iouring() {
        return;
    }

    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let pool = driver.buffer_pool().unwrap();
    let op = RecvManaged::new(DropProbe(socket), &pool, 256, RecvFlags::empty()).unwrap();
    let PushEntry::Pending(_) = driver.push(op) else {
        panic!("expected pending RecvManaged");
    };
    driver.flush();

    drop(driver);

    let op_drop_step = OP_DROP_STEP.load(Ordering::SeqCst);
    let first_dealloc_step = FIRST_DEALLOC_STEP.load(Ordering::SeqCst);
    assert!(op_drop_step > 0, "in-flight op was not dropped");
    assert_eq!(DEALLOC_COUNT.load(Ordering::SeqCst), 2);
    assert!(
        op_drop_step < first_dealloc_step,
        "buffer pool freed at step {first_dealloc_step} before in-flight op was cancelled and \
         dropped at step {op_drop_step}"
    );
}
