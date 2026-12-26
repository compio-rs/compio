use std::{
    cell::{Cell, RefCell, UnsafeCell},
    fmt::Debug,
    io,
    mem::{self, MaybeUninit},
    ops::{Deref, DerefMut},
    rc::{Rc, Weak},
    slice,
    task::{Context, Poll, Waker},
};

use compio_buf::{IoBuf, IoBufMut, SetLen};

use crate::{
    BoxAllocator, BufferAllocator, Cancel,
    buffer_alloc::{BufPtr, BufferAlloc},
    sys::BufControl,
};

/// Configures a [`BufferPool`]. See [`crate::Proactor::create_buffer_pool`].
#[derive(Debug, Clone, Copy)]
pub struct BufferPoolBuilder {
    alloc: BufferAlloc,
    count: u16,
    size: usize,
}

impl Default for BufferPoolBuilder {
    fn default() -> Self {
        Self {
            alloc: BufferAlloc::new::<BoxAllocator>(),
            count: 8,
            size: 8192,
        }
    }
}

impl BufferPoolBuilder {
    /// Create the builder with default config.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of buffers, rounded up to a power of two. Defaults to 8.
    pub fn count(&mut self, count: u16) -> &mut Self {
        self.count = count;
        self
    }

    /// Capacity of each buffer in bytes. Defaults to 8192.
    pub fn buffer_len(&mut self, len: usize) -> &mut Self {
        self.size = len;
        self
    }

    /// Use `A` instead of [`BoxAllocator`] for this pool.
    pub fn allocator<A: BufferAllocator>(&mut self) -> &mut Self {
        self.alloc = BufferAlloc::new::<A>();
        self
    }

    fn validate(&self) -> io::Result<(u16, u32)> {
        let size = u32::try_from(self.size).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Buffer size too large. Should be able to fit into u32.",
            )
        })?;
        let count = match self.count {
            0 => None,
            count => count.checked_next_power_of_two(),
        }
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Buffer pool size must be nonzero, and its next power of two must fit into u16.",
            )
        })?;
        Ok((count, size))
    }
}

/// The buffer pools of a proactor, indexed by buffer group id.
pub(crate) struct BufferPools {
    /// Identity of the owning proactor
    owner: Rc<()>,
    default_config: BufferPoolBuilder,
    default: Option<BufferPool>,
    entries: Vec<Entry>,
}

enum Entry {
    Active(Rc<Shared>),
    /// Released; its group id is free once no operation leases it.
    Retired(Weak<Shared>),
}

impl BufferPools {
    pub(crate) fn new(default_config: BufferPoolBuilder) -> Self {
        Self {
            owner: Rc::new(()),
            default_config,
            default: None,
            entries: Vec::new(),
        }
    }

    pub(crate) fn default_pool(&mut self, driver: &mut crate::Driver) -> io::Result<BufferPool> {
        if let Some(pool) = &self.default {
            return Ok(pool.clone());
        }
        let config = self.default_config;
        let pool = self.create(driver, &config)?;
        self.default = Some(pool.clone());
        Ok(pool)
    }

    pub(crate) fn create(
        &mut self,
        driver: &mut crate::Driver,
        config: &BufferPoolBuilder,
    ) -> io::Result<BufferPool> {
        let (count, size) = config.validate()?;
        let bgid = self.free_group()?;
        let alloc = config.alloc;
        // Zeroed once, so the parts of a message buffer the receiver skips,
        // like padding, are still initialized when the buffer is read whole.
        let bufs = (0..count)
            .map(|_| {
                let ptr = alloc.allocate(size);
                // SAFETY: The allocation is `size` bytes long.
                unsafe { ptr.as_ptr().write_bytes(0, size as usize) };
                Some(ptr)
            })
            .collect::<Vec<_>>();
        // SAFETY: `Shared` owns the buffers for as long as the control lives,
        // and only hands them out once taken.
        let ctrl = unsafe { BufControl::new(driver, &bufs, size, bgid) };
        let shared = Rc::new(Shared {
            inner: UnsafeCell::new(Inner {
                alloc,
                ctrl,
                size,
                bufs,
            }),
            owner: Rc::downgrade(&self.owner),
            bgid,
            closed: Cell::new(false),
            ops: RefCell::default(),
            returned: Cell::new(0),
            waiters: RefCell::default(),
        });
        let pool = BufferPool {
            shared: Rc::downgrade(&shared),
        };
        let entry = Entry::Active(shared);
        match self.entries.get_mut(bgid as usize) {
            Some(slot) => *slot = entry,
            None => self.entries.push(entry),
        }
        Ok(pool)
    }

    /// Find a group id that no pool or in-flight operation uses. A retired id
    /// is reused only after its leases end, or a stale operation would select
    /// from the new pool's ring and take the buffer from the old pool.
    fn free_group(&self) -> io::Result<u16> {
        let free = self
            .entries
            .iter()
            .position(|entry| matches!(entry, Entry::Retired(weak) if weak.strong_count() == 0))
            .unwrap_or(self.entries.len());
        u16::try_from(free).map_err(|_| {
            io::Error::new(
                io::ErrorKind::ResourceBusy,
                "Too many buffer pools are alive.",
            )
        })
    }

    /// Release a pool, returning the operations to cancel.
    pub(crate) fn release(
        &mut self,
        driver: &mut crate::Driver,
        pool: &BufferPool,
    ) -> io::Result<Vec<Cancel>> {
        let Some(shared) = pool.shared.upgrade() else {
            return Ok(Vec::new());
        };
        if !self.owns(pool) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The buffer pool belongs to another proactor.",
            ));
        }
        if self.is_default(pool) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The default buffer pool cannot be released.",
            ));
        }
        let slot = &mut self.entries[shared.bgid as usize];
        let Entry::Active(owned) = mem::replace(slot, Entry::Retired(Rc::downgrade(&shared)))
        else {
            return Ok(Vec::new());
        };
        // SAFETY: Nothing else accesses the inner state during the call.
        if let Err(e) = unsafe { owned.with(|inner| inner.ctrl.unregister(driver)) } {
            // The kernel may still select its buffers, so keep it alive.
            *slot = Entry::Active(owned);
            return Err(e);
        }
        owned.closed.set(true);
        owned.wake();
        Ok(mem::take(&mut *owned.ops.borrow_mut()))
    }

    pub(crate) fn owns(&self, pool: &BufferPool) -> bool {
        pool.shared
            .upgrade()
            .is_some_and(|shared| Weak::ptr_eq(&shared.owner, &Rc::downgrade(&self.owner)))
    }

    pub(crate) fn is_default(&self, pool: &BufferPool) -> bool {
        self.default
            .as_ref()
            .is_some_and(|default| default.ptr_eq(pool))
    }
}

/// The error of an operation that found no available buffer in its pool, see
/// [`crate::ErrorExt::is_buffer_exhausted`].
#[derive(Debug)]
pub(crate) struct Exhausted;

impl std::fmt::Display for Exhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("buffer pool has no available buffer")
    }
}

impl std::error::Error for Exhausted {}

impl Exhausted {
    pub(crate) fn error() -> io::Error {
        io::Error::new(io::ErrorKind::ResourceBusy, Self)
    }
}

/// A buffer slot. It's always 1-pointer sized thanks to niche optimization.
pub(crate) type Slot = Option<BufPtr>;

const _: () = assert!(size_of::<Slot>() == size_of::<usize>());

/// A buffer pool.
///
/// This type by itself does nothing, and should only be used by `*Managed` ops.
/// It does not keep the pool alive: the proactor owns the pool until
/// [`crate::Proactor::release_buffer_pool`] or its own drop.
#[derive(Clone)]
pub struct BufferPool {
    shared: Weak<Shared>,
}

/// A strong reference held by an operation whose buffer the kernel selects, so
/// that the buffers stay valid until the operation ends.
#[cfg(io_uring)]
#[derive(Clone)]
pub(crate) struct BufferPoolLease {
    shared: Rc<Shared>,
}

/// A unique reference to a buffer within the buffer pool.
///
/// Dropping this type will reset the buffer back to the pool instead of
/// releasing buffer's memory.
#[derive(Debug)]
pub struct BufferRef {
    /// Allocator to deallocate the buffer in case the driver is dropped.
    alloc: BufferAlloc,
    /// Initialized length of the buffer, set with [`SetLen`]
    len: u32,
    /// User-set capacity, default to `full_cap`
    cap: u32,
    /// Full capacity of the buffer, used to release memory if driver (buffer
    /// pool) is dropped
    full_cap: u32,
    /// Weak handle of the buffer pool
    shared: Weak<Shared>,
    /// Pointer of the buffer
    ptr: BufPtr,
    /// Buffer id (index within the Vec)
    buffer_id: u16,
}

struct Shared {
    inner: UnsafeCell<Inner>,
    owner: Weak<()>,
    bgid: u16,
    /// Released: no new operations, and buffers are not handed back out.
    closed: Cell<bool>,
    /// Operations to cancel on release
    ops: RefCell<Vec<Cancel>>,
    /// Number of buffers returned, see [`BufferPool::returned`]
    returned: Cell<u64>,
    /// Tasks waiting for a buffer to be returned
    waiters: RefCell<Vec<Waker>>,
}

struct Inner {
    /// Allocator of the buffers
    alloc: BufferAlloc,

    /// Control block corresponds to each driver
    ctrl: BufControl,

    /// Size of each buffer
    size: u32,

    /// Buffer pointers
    bufs: Vec<Slot>,
}

impl Drop for Shared {
    fn drop(&mut self) {
        let inner = self.inner.get_mut();
        for buf in mem::take(&mut inner.bufs).into_iter().flatten() {
            // SAFETY: The kernel no longer uses the buffers: the ring is
            // unregistered or closed, and no operation leases them.
            unsafe { inner.alloc.deallocate(buf, inner.size) };
        }
    }
}

impl Debug for BufferPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(shared) = self.shared.upgrade() {
            f.debug_struct("BufferPool")
                .field("shared", &shared)
                .finish()
        } else {
            f.debug_struct("BufferPool")
                .field("shared", &"<dropped>")
                .finish()
        }
    }
}

impl Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        struct Buf {
            ptr: BufPtr,
        }

        impl Debug for Buf {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "Buf<{:p}>", self.ptr)
            }
        }

        struct BuffersDebug<'a> {
            buffers: &'a [Slot],
        }

        impl Debug for BuffersDebug<'_> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_list()
                    .entries(self.buffers.iter().map(|buf| buf.map(|ptr| Buf { ptr })))
                    .finish()
            }
        }

        unsafe {
            self.with(|inner| {
                let buffers = BuffersDebug {
                    buffers: &inner.bufs,
                };
                f.debug_struct("Shared")
                    .field("control", &inner.ctrl)
                    .field("size", &inner.size)
                    .field("closed", &self.closed.get())
                    .field("buffers", &buffers)
                    .finish()
            })
        }
    }
}

impl BufferPool {
    /// Pop an available buffer from the pool with given capacity.
    ///
    /// This is not supported by a pool whose buffers are in an io-uring
    /// buffer ring, and will always return [`Unsupported`] there.
    ///
    /// [`Unsupported`]: io::ErrorKind::Unsupported
    pub fn pop(&self) -> io::Result<BufferRef> {
        let shared = self.open()?;
        let buffer_id = unsafe { shared.with(|inner| inner.ctrl.pop()) }?;

        Ok(shared
            .take_ref(buffer_id)
            .expect("Buffer should be available"))
    }

    /// Take the indicated buffer from the pool.
    ///
    /// Returns `None` if the buffer is not reset back yet or does not exist.
    pub fn take(&self, buffer_id: u16) -> io::Result<Option<BufferRef>> {
        Ok(self.shared()?.take_ref(buffer_id))
    }

    /// Reset the `buffer_id` so that it's available for kernel to use, return
    /// whether a buffer has been reset.
    ///
    /// This is the same as `take(buffer_id)` and immediately drop it.
    pub fn reset(&self, buffer_id: u16) -> io::Result<bool> {
        Ok(self.shared()?.reset_id(buffer_id))
    }

    /// Test if the buffers are in an io-uring buffer ring the kernel selects
    /// from.
    ///
    /// This is false on a pool that fell back to user space because the
    /// buffer ring could not be registered, or because the kernel does not
    /// support recvmsg multishot (Linux 6.0).
    #[cfg(io_uring)]
    pub fn is_io_uring(&self) -> io::Result<bool> {
        Ok(unsafe { self.shared()?.with(|inner| inner.ctrl.is_io_uring()) })
    }

    /// A counter of buffers returned to the pool, for [`Self::poll_returned`].
    pub fn returned(&self) -> u64 {
        self.shared
            .upgrade()
            .map_or(0, |shared| shared.returned.get())
    }

    /// Wait until a buffer is returned after [`Self::returned`] gave `since`,
    /// or the pool is released.
    ///
    /// A task that keeps the buffers it holds while waiting may wait forever.
    pub fn poll_returned(&self, since: u64, cx: &mut Context<'_>) -> Poll<()> {
        let Some(shared) = self.shared.upgrade() else {
            return Poll::Ready(());
        };
        if shared.closed.get() || shared.returned.get() != since {
            return Poll::Ready(());
        }
        let mut waiters = shared.waiters.borrow_mut();
        if !waiters.iter().any(|w| w.will_wake(cx.waker())) {
            waiters.push(cx.waker().clone());
        }
        Poll::Pending
    }

    /// Test if the pool has been released, or dropped with its proactor.
    pub fn is_released(&self) -> bool {
        self.shared
            .upgrade()
            .is_none_or(|shared| shared.closed.get())
    }

    /// Keep the pool alive for an operation that uses it.
    #[cfg(io_uring)]
    pub(crate) fn lease(&self) -> io::Result<BufferPoolLease> {
        Ok(BufferPoolLease {
            shared: self.open()?,
        })
    }

    /// Cancel the operation when the pool is released.
    pub(crate) fn track(&self, op: Cancel) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let mut ops = shared.ops.borrow_mut();
        if ops.len() == ops.capacity() {
            ops.retain(Cancel::is_alive);
        }
        ops.push(op);
    }

    pub(crate) fn ptr_eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.shared, &other.shared)
    }

    fn shared(&self) -> io::Result<Rc<Shared>> {
        self.shared.upgrade().ok_or_else(released)
    }

    fn open(&self) -> io::Result<Rc<Shared>> {
        let shared = self.shared()?;
        if shared.closed.get() {
            return Err(released());
        }
        Ok(shared)
    }
}

fn released() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "The buffer pool has been released",
    )
}

#[cfg(io_uring)]
impl BufferPoolLease {
    /// Take the indicated buffer, see [`BufferPool::take`].
    pub(crate) fn take(&self, buffer_id: u16) -> Option<BufferRef> {
        self.shared.take_ref(buffer_id)
    }

    /// Reset the indicated buffer, see [`BufferPool::reset`].
    pub(crate) fn reset(&self, buffer_id: u16) -> bool {
        self.shared.reset_id(buffer_id)
    }

    /// Get the group id of the buffer ring.
    pub(crate) fn buffer_group(&self) -> u16 {
        unsafe { self.shared.with(|inner| inner.ctrl.buffer_group()) }
    }
}

impl Shared {
    /// # Safety
    ///
    /// `f` must not access [`Self::inner`] reentrantly
    #[inline(always)]
    unsafe fn with<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&mut Inner) -> R,
    {
        f(unsafe { &mut *self.inner.get() })
    }

    fn take_ref(self: &Rc<Self>, buffer_id: u16) -> Option<BufferRef> {
        let (ptr, alloc, cap) = unsafe {
            self.with(|inner| {
                let ptr = inner.bufs.get_mut(buffer_id as usize)?.take()?;
                Some((ptr, inner.alloc, inner.size))
            })
        }?;
        Some(BufferRef {
            alloc,
            len: 0,
            cap,
            full_cap: cap,
            shared: Rc::downgrade(self),
            ptr,
            buffer_id,
        })
    }

    fn reset_id(&self, buffer_id: u16) -> bool {
        let ptr = unsafe { self.with(|inner| inner.bufs.get_mut(buffer_id as usize)?.take()) };
        let Some(ptr) = ptr else {
            return false;
        };
        self.reset(buffer_id, ptr);
        true
    }

    fn reset(&self, buffer_id: u16, ptr: BufPtr) {
        let closed = self.closed.get();
        unsafe {
            self.with(|inner| {
                inner.bufs[buffer_id as usize] = Some(ptr);
                // A released pool keeps the buffer until it is dropped.
                if !closed {
                    inner.ctrl.reset(buffer_id, ptr, inner.size);
                }
            })
        }
        if !closed {
            self.returned.set(self.returned.get().wrapping_add(1));
            self.wake();
        }
    }

    /// Wake every waiter. Each re-checks what it waits for, so waking all of
    /// them keeps a waiter that leaves the buffer unused from stalling others.
    fn wake(&self) {
        let waiters = mem::take(&mut *self.waiters.borrow_mut());
        for waker in waiters {
            waker.wake();
        }
    }
}

impl BufferRef {
    /// Set the capacity of this buffer.
    ///
    /// This does nothing if `cap` is greater than underlying buffer's
    /// length.
    pub fn with_capacity(mut self, cap: usize) -> Self {
        self.set_capacity(cap);
        self
    }

    /// Set the capacity of this buffer.
    ///
    /// This does nothing if `cap` is greater than underlying buffer's
    /// length or equals 0.
    pub fn set_capacity(&mut self, cap: usize) {
        if cap == 0 || cap > self.full_cap as usize {
            return;
        }
        self.cap = cap as u32;
        self.len = self.len.min(self.cap);
    }
}

impl Deref for BufferRef {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        // SAFETY: `SetLen` guarantees the range is initialized
        unsafe { slice::from_raw_parts(self.ptr.as_ptr().cast(), self.len as usize) }
    }
}

impl DerefMut for BufferRef {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: `SetLen` guarantees the range is initialized
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr() as _, self.len as usize) }
    }
}

impl IoBuf for BufferRef {
    fn as_init(&self) -> &[u8] {
        self
    }
}

impl SetLen for BufferRef {
    unsafe fn set_len(&mut self, len: usize) {
        debug_assert!(len <= u32::MAX as usize);
        self.len = (len as u32).min(self.cap);
    }
}

impl IoBufMut for BufferRef {
    unsafe fn as_uninit(&mut self) -> &mut [MaybeUninit<u8>] {
        // SAFETY: Cap is initialized as the buffer length, and setting it is
        // is capped at full_cap, so it will never exceed buffer length. Pointer
        // is not deallocated.
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), self.cap as usize) }
    }
}

impl Drop for BufferRef {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            // If the buffer pool is alive, set the pointer back
            shared.reset(self.buffer_id, self.ptr);
        } else {
            unsafe { self.alloc.deallocate(self.ptr, self.full_cap) }
        }
    }
}
