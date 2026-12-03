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

#[test]
fn buffer_group_claim_use_and_evict() {
    use compio_driver::BufferPoolConfig;

    let mut driver = Proactor::new().unwrap();
    let mut other_driver = Proactor::new().unwrap();

    let default_pool = driver.buffer_group().default_pool().unwrap();
    let pool1 = driver
        .buffer_group()
        .claim(BufferPoolConfig::new().size(4).buffer_len(4096))
        .unwrap();
    let pool2 = driver
        .buffer_group()
        .claim(BufferPoolConfig::new().size(8).buffer_len(16384))
        .unwrap();

    assert_ne!(default_pool.id(), pool1.id());
    assert_ne!(pool1.id(), pool2.id());
    assert!(pool1.is_alive());
    assert_eq!(pool1.capacity().unwrap(), 4);
    assert_eq!(pool1.buffer_len().unwrap(), 4096);
    assert_eq!(pool2.capacity().unwrap(), 8);
    assert_eq!(pool2.buffer_len().unwrap(), 16384);

    // Real managed read using the claimed custom pool.
    #[cfg(not(windows))]
    let file = std::fs::File::open("Cargo.toml").unwrap();
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED)
            .open("Cargo.toml")
            .unwrap()
    };
    let fd = SharedFd::new(file);
    driver.attach(fd.as_raw_fd()).unwrap();

    let op = ReadManagedAt::new(fd, 0, &pool2, 1024).unwrap();
    let res = push_and_wait(&mut driver, op);
    let buffer = unsafe { res.take_buffer() }.unwrap().unwrap();
    assert!(std::str::from_utf8(&buffer).unwrap().starts_with("[package]"));

    // Cannot evict the default pool or a pool from another proactor.
    assert_eq!(
        driver
            .buffer_group()
            .evict(default_pool)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert_eq!(
        other_driver
            .buffer_group()
            .evict(pool1.clone())
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidInput
    );

    // Evict pool1 and verify bindings are invalidated and bgid is recycled.
    let pool1_id = pool1.id();
    let pool1_clone = pool1.clone();
    driver.buffer_group().evict(pool1).unwrap();
    assert!(!pool1_clone.is_alive());
    assert_eq!(
        driver.buffer_group().evict(pool1_clone).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );

    let pool3 = driver
        .buffer_group()
        .claim(BufferPoolConfig::new().size(4).buffer_len(2048))
        .unwrap();
    assert_eq!(pool3.id(), pool1_id);

    // BufferRef outliving an evicted pool safely deallocates on drop.
    driver.buffer_group().evict(pool2).unwrap();
    drop(buffer);
}
