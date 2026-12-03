use std::{
    borrow::Borrow,
    cell::UnsafeCell,
    fmt::Debug,
    io,
    mem::{self, MaybeUninit},
    ops::{Deref, DerefMut},
    ptr::{self, NonNull},
    rc::{Rc, Weak},
    slice,
    sync::atomic::{AtomicU64, Ordering},
};

use compio_buf::{IoBuf, IoBufMut, SetLen};

use crate::sys::BufControl;

/// Trait used to allocate buffers for compio-driver's buffer pool.
///
/// Default implementation is [`BoxAllocator`], which uses [`Box`] to allocate
/// and deallocate each buffer.
pub trait BufferAllocator {
    /// Allocate a chunk of memory with `len`.
    fn allocate(len: u32) -> NonNull<MaybeUninit<u8>>;

    /// Deallocate a chunk of memory.
    ///
    /// # Safety
    ///
    /// The pointer passed in must be previously allocated by this allocator.
    unsafe fn deallocate(ptr: NonNull<MaybeUninit<u8>>, len: u32);
}

/// Default implementation of [`BufferAllocator`].
pub struct BoxAllocator;

// Default implementation of [`BufferAllocator`]
impl BufferAllocator for BoxAllocator {
    fn allocate(len: u32) -> NonNull<MaybeUninit<u8>> {
        let ptr = Box::into_raw(Box::<[u8]>::new_uninit_slice(len as usize)).cast();
        // SAFETY: Creating `NonNull` from `Box`
        unsafe { NonNull::new_unchecked(ptr) }
    }

    unsafe fn deallocate(ptr: NonNull<MaybeUninit<u8>>, len: u32) {
        let ptr = ptr::slice_from_raw_parts_mut(ptr.as_ptr(), len as usize);
        // SAFETY: Caller guarantees the pointer was allocated by us with `len`
        _ = unsafe { Box::from_raw(ptr) };
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct BufferAlloc {
    allocate: fn(len: u32) -> NonNull<MaybeUninit<u8>>,
    deallocate: unsafe fn(ptr: NonNull<MaybeUninit<u8>>, len: u32),
}

impl BufferAlloc {
    pub fn new<A: BufferAllocator>() -> Self {
        Self {
            allocate: A::allocate,
            deallocate: A::deallocate,
        }
    }
}

/// Unique identifier of a buffer pool within a [`Proactor`](crate::Proactor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BufferGroupId(pub(crate) u16);

impl BufferGroupId {
    /// Return the raw `u16` buffer group id.
    pub const fn as_u16(self) -> u16 {
        self.0
    }
}

/// Configuration for creating a [`BufferPool`].
#[derive(Debug, Clone)]
pub struct BufferPoolConfig {
    pub(crate) size: u16,
    pub(crate) buffer_len: usize,
    pub(crate) flags: u16,
    pub(crate) allocator: BufferAlloc,
}

impl Default for BufferPoolConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl BufferPoolConfig {
    /// Create a default buffer pool configuration (8 buffers of 8192 bytes,
    /// [`BoxAllocator`]).
    pub fn new() -> Self {
        Self {
            size: 8,
            buffer_len: 8192,
            flags: 0,
            allocator: BufferAlloc::new::<BoxAllocator>(),
        }
    }

    /// Number of buffers in the pool (rounded up to the next power of two, max
    /// 32768).
    pub fn size(mut self, size: u16) -> Self {
        self.size = size;
        self
    }

    /// Length of each buffer in bytes.
    pub fn buffer_len(mut self, len: usize) -> Self {
        self.buffer_len = len;
        self
    }

    /// Flags for initializing the buffer pool (io-uring only).
    pub fn flags(mut self, flags: u16) -> Self {
        self.flags = flags;
        self
    }

    /// Custom allocator for buffers in this pool.
    pub fn allocator<A: BufferAllocator>(mut self) -> Self {
        self.allocator = BufferAlloc::new::<A>();
        self
    }
}

/// A buffer pointer without length part.
pub(crate) type BufPtr = NonNull<MaybeUninit<u8>>;
/// A buffer slot. It's always 1-pointer sized thanks to niche optimization.
pub(crate) type Slot = Option<BufPtr>;

const _: () = assert!(size_of::<Slot>() == size_of::<usize>());

/// A buffer pool.
///
/// This type by itself does nothing, and should only be used by `*Managed` ops.
#[derive(Clone)]
pub struct BufferPool {
    shared: Weak<Shared>,
    bgid: u16,
    proactor_id: u64,
}

#[repr(transparent)]
#[derive(Debug)]
pub(crate) struct BufferPoolRoot {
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

#[repr(transparent)]
struct Shared {
    inner: UnsafeCell<Inner>,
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

impl BufferPoolRoot {
    /// Maximum number of buffers per pool (io_uring pbuf ring limit: 1 << 15).
    const MAX_NUM_BUFS: u16 = 1 << 15;

    pub(crate) fn new(
        driver: &mut crate::Driver,
        bgid: u16,
        config: &BufferPoolConfig,
    ) -> io::Result<Self> {
        if config.size == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Buffer pool size must be greater than 0.",
            ));
        }
        let num_of_bufs = config
            .size
            .checked_next_power_of_two()
            .filter(|&n| n <= Self::MAX_NUM_BUFS)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Buffer pool size too large. Rounded power of two must be <= 32768.",
                )
            })?;
        let size: u32 = config.buffer_len.try_into().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Buffer size too large. Should be able to fit into u32.",
            )
        })?;
        let alloc = config.allocator;
        let bufs = (0..num_of_bufs)
            .map(|_| Some((alloc.allocate)(size)))
            .collect::<Vec<_>>();
        let ctrl = match unsafe { BufControl::new(driver, bgid, &bufs, size, config.flags) } {
            Ok(ctrl) => ctrl,
            Err(err) => {
                for buf in bufs.into_iter().flatten() {
                    unsafe { (alloc.deallocate)(buf, size) };
                }
                return Err(err);
            }
        };

        Ok(Self {
            shared: Shared {
                inner: Inner {
                    alloc,
                    ctrl,
                    size,
                    bufs,
                }
                .into(),
            }
            .into(),
        })
    }

    /// Release the buffer pool and deallocate all buffers.
    ///
    /// If the buffer pool root is dropped without calling this function,
    /// everything will be leaked and there will be no chance to recover them
    /// back, except those have been taken by [`BufferRef`], which will be
    /// released when they're dropped.
    ///
    /// If the control block failed to release, this function will return an io
    /// Error without deallocating buffers, and it's possible to retry.
    ///
    /// # Safety
    ///
    /// [`BufferPoolRoot`] must not be used after `release` is called and
    /// returned successfully. Only thing that's safe to do afterwards is to
    /// drop it.
    pub(crate) unsafe fn release(&mut self, driver: &mut crate::Driver) -> io::Result<()> {
        unsafe {
            self.shared.with(|inner| {
                inner.ctrl.release(driver)?;
                for buf in mem::take(&mut inner.bufs).into_iter().flatten() {
                    // Control is successfully released, now deallocate buffers
                    (inner.alloc.deallocate)(buf, inner.size)
                }
                io::Result::Ok(())
            })
        }?;

        Ok(())
    }

    pub(crate) fn get_pool(&self, bgid: u16, proactor_id: u64) -> BufferPool {
        BufferPool {
            shared: Rc::downgrade(&self.shared),
            bgid,
            proactor_id,
        }
    }

    pub(crate) fn matches(&self, pool: &BufferPool) -> bool {
        pool.shared
            .upgrade()
            .is_some_and(|shared| Rc::ptr_eq(&self.shared, &shared))
    }

    pub(crate) fn is_unique(&self) -> bool {
        Rc::strong_count(&self.shared) == 1
    }
}

static NEXT_PROACTOR_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) struct BufferGroupState {
    proactor_id: u64,
    default_config: BufferPoolConfig,
    default_pool: Option<BufferPoolRoot>,
    pools: Vec<Option<BufferPoolRoot>>,
    free_ids: Vec<u16>,
}

impl BufferGroupState {
    const DEFAULT_BGID: u16 = 1;
    const FIRST_CUSTOM_BGID: u16 = 2;

    pub(crate) fn new(default_config: BufferPoolConfig) -> Self {
        Self {
            proactor_id: NEXT_PROACTOR_ID.fetch_add(1, Ordering::Relaxed),
            default_config,
            default_pool: None,
            pools: Vec::new(),
            free_ids: Vec::new(),
        }
    }

    pub(crate) fn default_pool(&mut self, driver: &mut crate::Driver) -> io::Result<BufferPool> {
        let root = match &mut self.default_pool {
            Some(root) => root,
            None => self.default_pool.insert(BufferPoolRoot::new(
                driver,
                Self::DEFAULT_BGID,
                &self.default_config,
            )?),
        };
        Ok(root.get_pool(Self::DEFAULT_BGID, self.proactor_id))
    }

    pub(crate) fn claim(
        &mut self,
        driver: &mut crate::Driver,
        config: &BufferPoolConfig,
    ) -> io::Result<BufferPool> {
        let (bgid, slot_idx, from_free_list) = if let Some(bgid) = self.free_ids.pop() {
            (bgid, (bgid - Self::FIRST_CUSTOM_BGID) as usize, true)
        } else {
            let slot_idx = self.pools.len();
            let bgid = u16::try_from(slot_idx + Self::FIRST_CUSTOM_BGID as usize)
                .map_err(|_| io::Error::other("buffer group id exhausted"))?;
            (bgid, slot_idx, false)
        };

        let root = match BufferPoolRoot::new(driver, bgid, config) {
            Ok(root) => root,
            Err(err) => {
                if from_free_list {
                    self.free_ids.push(bgid);
                }
                return Err(err);
            }
        };

        let pool = root.get_pool(bgid, self.proactor_id);
        if slot_idx < self.pools.len() {
            self.pools[slot_idx] = Some(root);
        } else {
            self.pools.push(Some(root));
        }
        Ok(pool)
    }

    pub(crate) fn evict(
        &mut self,
        driver: &mut crate::Driver,
        pool: BufferPool,
    ) -> io::Result<()> {
        if pool.proactor_id != self.proactor_id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "BufferPool does not belong to this proactor",
            ));
        }
        if pool.bgid == Self::DEFAULT_BGID {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Cannot evict the default buffer pool",
            ));
        }
        let Some(slot_idx) = pool.bgid.checked_sub(Self::FIRST_CUSTOM_BGID).map(usize::from) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid buffer pool id",
            ));
        };
        let Some(slot) = self.pools.get_mut(slot_idx) else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "BufferPool not found or already evicted",
            ));
        };
        let Some(root) = slot.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "BufferPool not found or already evicted",
            ));
        };
        if !root.matches(&pool) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "BufferPool has already been evicted",
            ));
        }

        // SAFETY: `root` is immediately dropped on success.
        unsafe { root.release(driver) }?;
        *slot = None;
        self.free_ids.push(pool.bgid);
        Ok(())
    }

    pub(crate) fn release_all(&mut self, driver: &mut crate::Driver) {
        if let Some(mut root) = self.default_pool.take() {
            debug_assert!(root.is_unique());
            _ = unsafe { root.release(driver) };
        }
        for mut root in self.pools.drain(..).flatten() {
            debug_assert!(root.is_unique());
            _ = unsafe { root.release(driver) };
        }
        self.free_ids.clear();
    }
}

/// Proactor-level manager for multiple [`BufferPool`]s.
pub struct BufferGroup<'a> {
    driver: &'a mut crate::Driver,
    state: &'a mut BufferGroupState,
}

impl<'a> BufferGroup<'a> {
    pub(crate) fn new(driver: &'a mut crate::Driver, state: &'a mut BufferGroupState) -> Self {
        Self { driver, state }
    }

    /// Get the default [`BufferPool`] (lazily initialized).
    pub fn default_pool(&mut self) -> io::Result<BufferPool> {
        self.state.default_pool(self.driver)
    }

    /// Claim and register a new custom [`BufferPool`] with the given config.
    pub fn claim(&mut self, config: impl Borrow<BufferPoolConfig>) -> io::Result<BufferPool> {
        self.state.claim(self.driver, config.borrow())
    }

    /// Evict a previously claimed [`BufferPool`], releasing its resources and
    /// invalidating any existing bindings to it.
    pub fn evict(&mut self, pool: BufferPool) -> io::Result<()> {
        self.state.evict(self.driver, pool)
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
                    .field("buffers", &buffers)
                    .finish()
            })
        }
    }
}

impl BufferPool {
    /// Pop an available buffer from the pool with given capacity.
    ///
    /// This operation is not supported on io-uring driver and will always
    /// return [`Unsupported`].
    ///
    /// [`Unsupported`]: io::ErrorKind::Unsupported
    pub fn pop(&self) -> io::Result<BufferRef> {
        let buffer_id = unsafe { self.with(|inner| inner.ctrl.pop()) }??;

        Ok(self.take(buffer_id)?.expect("Buffer should be available"))
    }

    /// Take the indicated buffer from the pool.
    ///
    /// Returns `None` if the buffer is not reset back yet or does not exist.
    pub fn take(&self, buffer_id: u16) -> io::Result<Option<BufferRef>> {
        let shared = self.shared()?;
        let Some(ptr) = shared.take(buffer_id) else {
            return Ok(None);
        };
        let cap = shared.len();

        Ok(Some(BufferRef {
            alloc: shared.alloc(),
            len: 0,
            cap,
            full_cap: cap,
            shared: Rc::downgrade(&shared),
            ptr,
            buffer_id,
        }))
    }

    /// Reset the `buffer_id` so that it's available for kernel to use, return
    /// whether a buffer has been reset.
    ///
    /// This is the same as `take(buffer_id)` and immediately drop it.
    pub fn reset(&self, buffer_id: u16) -> io::Result<bool> {
        let shared = self.shared()?;
        let Some(buf) = shared.take(buffer_id) else {
            return Ok(false);
        };
        shared.reset(buffer_id, buf);
        Ok(true)
    }

    fn shared(&self) -> io::Result<Rc<Shared>> {
        self.shared.upgrade().ok_or_else(|| {
            io::Error::other("The buffer pool has been evicted or the driver has been dropped")
        })
    }

    /// # Safety
    ///
    /// `f` must not access `self` reentrantly
    unsafe fn with<F, R>(&self, f: F) -> io::Result<R>
    where
        F: FnOnce(&mut Inner) -> R,
    {
        Ok(unsafe { self.shared()?.with(f) })
    }

    /// Return the [`BufferGroupId`] of this buffer pool.
    pub fn id(&self) -> BufferGroupId {
        BufferGroupId(self.bgid)
    }

    /// Return whether this buffer pool is still active (not evicted and driver
    /// still alive).
    pub fn is_alive(&self) -> bool {
        self.shared.strong_count() > 0
    }

    /// Return the byte length of each buffer in this pool.
    pub fn buffer_len(&self) -> io::Result<usize> {
        Ok(self.shared()?.len() as usize)
    }

    /// Return the number of buffer slots in this pool.
    pub fn capacity(&self) -> io::Result<u16> {
        unsafe { self.with(|inner| inner.bufs.len() as u16) }
    }

    /// Get the group id of this buffer pool.
    #[cfg(io_uring)]
    pub(crate) fn buffer_group(&self) -> io::Result<u16> {
        unsafe { self.with(|i| i.ctrl.buffer_group()) }
    }

    /// Test if the buffer pool is an io_uring one.
    #[cfg(fusion)]
    pub fn is_io_uring(&self) -> io::Result<bool> {
        unsafe { self.with(|inner| inner.ctrl.is_io_uring()) }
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

    fn alloc(&self) -> BufferAlloc {
        unsafe { self.with(|inner| inner.alloc) }
    }

    fn take(&self, buffer_id: u16) -> Option<BufPtr> {
        unsafe { self.with(|inner| inner.bufs.get_mut(buffer_id as usize)?.take()) }
    }

    fn reset(&self, buffer_id: u16, ptr: BufPtr) {
        unsafe {
            self.with(|inner| {
                // This method might be called after `BufferPoolRoot::release`.
                if let Some(slot) = inner.bufs.get_mut(buffer_id as usize) {
                    *slot = Some(ptr);
                    inner.ctrl.reset(buffer_id, ptr, inner.size);
                } else {
                    (inner.alloc.deallocate)(ptr, inner.size);
                }
            })
        }
    }

    fn len(&self) -> u32 {
        unsafe { self.with(|inner| inner.size) }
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
        if cap == 0 {
            return;
        }
        self.cap = (cap as u32).min(self.full_cap);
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
            unsafe { (self.alloc.deallocate)(self.ptr, self.full_cap) }
        }
    }
}
