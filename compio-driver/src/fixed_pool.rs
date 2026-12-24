use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    io,
    mem::{self, MaybeUninit},
    ops::{Deref, DerefMut},
    rc::Rc,
    slice,
    task::Waker,
};

use compio_buf::{IoBuf, IoBufMut, SetLen, Slice, Uninit};

use crate::{
    BoxAllocator, BufferAllocator, Driver, Proactor, PushEntry,
    buffer_alloc::{BufPtr, BufferAlloc},
};

type Slot = (u16, BufPtr);

/// Allocated slots ready for ownership transfer to
/// [`crate::Proactor::register_pool`].
#[derive(Debug)]
pub struct FixedPool(Rc<Shared>);

/// Configures an independent fixed pool. See [`FixedPool::builder`].
#[derive(Debug, Clone)]
pub struct FixedPoolBuilder {
    alloc: BufferAlloc,
    count: u16,
    size: usize,
}

#[derive(Debug)]
struct Shared {
    alloc: BufferAlloc,
    size: u32,
    free: RefCell<Option<VecDeque<Slot>>>,
    waiters: RefCell<Waiters>,
}

#[derive(Debug, Default)]
struct Waiters {
    next: u64,
    pending: BTreeMap<u64, Waker>,
    active: usize,
}

/// A pending request for a fixed buffer from [`crate::Proactor::fixed_buf`].
///
/// Call [`Self::poll`] after a wake or to replace the waker. Dropping the
/// request cancels it and passes any unused notification to the next waiter.
#[derive(Debug)]
#[must_use = "dropping the waiter cancels the request"]
pub struct FixedBufWaiter {
    pool: Rc<Shared>,
    id: u64,
}

impl FixedPoolBuilder {
    /// Number of slots to allocate. Defaults to 8.
    pub fn count(&mut self, count: u16) -> &mut Self {
        self.count = count;
        self
    }

    /// Capacity of each slot in bytes. Defaults to 8192.
    pub fn buffer_len(&mut self, size: usize) -> &mut Self {
        self.size = size;
        self
    }

    /// Use `A` instead of [`BoxAllocator`] for this pool.
    pub fn allocator<A: BufferAllocator>(&mut self) -> &mut Self {
        self.alloc = BufferAlloc::new::<A>();
        self
    }

    /// Allocate all slots without registering them. Both dimensions must be
    /// nonzero and the capacity must fit in a `u32` and an `isize`.
    pub fn build(&self) -> io::Result<FixedPool> {
        if self.count == 0 || self.size == 0 || self.size > isize::MAX as usize {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let size = u32::try_from(self.size).map_err(|_| io::ErrorKind::InvalidInput)?;
        // Own the queue before allocating so unwinding releases partial
        // allocations.
        let pool = FixedPool(Rc::new(Shared {
            alloc: self.alloc,
            size,
            free: RefCell::new(Some(VecDeque::with_capacity(self.count.into()))),
            waiters: RefCell::default(),
        }));
        {
            let mut queue = pool.0.free.borrow_mut();
            let free = queue.as_mut().unwrap();
            for index in 0..self.count {
                free.push_back((index, self.alloc.allocate(size)));
            }
        }
        Ok(pool)
    }
}

pub(super) enum FixedPoolState {
    Empty,
    Uninit(FixedPoolBuilder),
    Init(FixedPool),
}

impl FixedPoolState {
    fn get(&mut self, driver: &mut Driver) -> io::Result<&Rc<Shared>> {
        loop {
            match self {
                Self::Empty => return Err(io::ErrorKind::NotFound.into()),
                Self::Uninit(builder) => {
                    let pool = builder.build()?;
                    self.init(driver, pool)?;
                }
                Self::Init(pool) => return Ok(&pool.0),
            }
        }
    }

    pub(super) fn pop(&mut self, driver: &mut Driver) -> io::Result<Option<FixedRef>> {
        self.get(driver)?.pop()
    }

    pub(super) fn init(&mut self, driver: &mut Driver, pool: FixedPool) -> io::Result<()> {
        pool.register(driver)?;
        *self = Self::Init(pool);
        Ok(())
    }

    pub(super) fn owns(&self, buf: &FixedRef) -> bool {
        matches!(self, Self::Init(pool) if pool.owns(buf))
    }
}

impl FixedPool {
    fn owns(&self, buf: &FixedRef) -> bool {
        Rc::ptr_eq(&self.0, &buf.pool)
    }

    fn register(&self, driver: &mut Driver) -> io::Result<()> {
        cfg_select! {
            io_uring => {
                if let Some(ring) = driver.as_iour_mut() {
                    let slots: Vec<_> = self
                        .0
                        .free
                        .borrow()
                        .as_ref()
                        .unwrap()
                        .iter()
                        .map(|(_, ptr)| libc::iovec {
                            iov_base: ptr.as_ptr().cast(),
                            iov_len: self.0.size as usize,
                        })
                        .collect();
                    // SAFETY: The proactor drops the ring before the pool.
                    // Checked-out slots remain owned by their leases.
                    unsafe { ring.inner().submitter().register_buffers(&slots)? };
                }
            }
            _ => {
                let _ = driver;
            }
        }
        Ok(())
    }
}

impl Drop for FixedPool {
    fn drop(&mut self) {
        let free = self.0.free.borrow_mut().take().unwrap();
        for (_, ptr) in free {
            // SAFETY: Only idle slots are in the queue.
            unsafe { self.0.alloc.deallocate(ptr, self.0.size) }
        }
        let pending = mem::take(&mut self.0.waiters.borrow_mut().pending);
        for waker in pending.into_values() {
            waker.wake();
        }
    }
}

impl FixedPool {
    /// Configure a new pool for [`crate::Proactor::register_pool`].
    pub fn builder() -> FixedPoolBuilder {
        FixedPoolBuilder {
            alloc: BufferAlloc::new::<BoxAllocator>(),
            count: 8,
            size: 8192,
        }
    }
}

impl Shared {
    fn pop(self: &Rc<Self>) -> io::Result<Option<FixedRef>> {
        let mut slots = self.free.borrow_mut();
        let free = slots.as_mut().ok_or(io::ErrorKind::NotFound)?;
        Ok(free
            .pop_front()
            .map(|slot| FixedRef::new(Rc::clone(self), slot)))
    }

    fn recheck(self: &Rc<Self>, waker: &Waker) -> io::Result<PushEntry<Waker, FixedRef>> {
        // Cloning a waker can return a slot. Recheck before going to sleep.
        let waker = waker.clone();
        Ok(match self.pop()? {
            Some(buf) => PushEntry::Ready(buf),
            None => PushEntry::Pending(waker),
        })
    }

    fn waiter(self: Rc<Self>, waker: Waker) -> FixedBufWaiter {
        let mut waiters = self.waiters.borrow_mut();
        let id = waiters.next;
        waiters.next += 1;
        waiters.active += 1;
        waiters.pending.insert(id, waker);
        drop(waiters);
        FixedBufWaiter { pool: self, id }
    }

    fn notify(&self, available: usize) {
        let mut waiters = self.waiters.borrow_mut();
        let notified = waiters.active - waiters.pending.len();
        if available > notified
            && let Some((_, waker)) = waiters.pending.pop_first()
        {
            // Waking a task can synchronously return another slot or cancel
            // a waiter. Commit the notification before calling user code.
            drop(waiters);
            waker.wake();
        }
    }
}

impl FixedBufWaiter {
    /// Like [`Proactor::fixed_buf`], but releases the proactor guard before
    /// cloning `waker` so the clone callback can borrow the proactor again.
    pub fn checkout(
        mut driver: impl DerefMut<Target = Proactor>,
        waker: &Waker,
    ) -> io::Result<PushEntry<Self, FixedRef>> {
        let proactor = &mut *driver;
        let pool = proactor.fixed_pool.get(&mut proactor.driver)?;
        if let Some(buf) = pool.pop()? {
            return Ok(PushEntry::Ready(buf));
        }
        // Until registration, notify must not count us as already woken.
        let pool = Rc::clone(pool);
        drop(driver);
        let entry = pool.recheck(waker)?;
        Ok(entry.map_pending(|waker| pool.waiter(waker)))
    }

    /// Try to take a buffer, updating the waker if still pending.
    ///
    /// A wake does not reserve a buffer. If another checkout took the slot,
    /// keep the returned waiter for the next wake.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::NotFound`] if the proactor has shut down.
    pub fn poll(self, waker: &Waker) -> io::Result<PushEntry<Self, FixedRef>> {
        if self
            .pool
            .waiters
            .borrow()
            .pending
            .get(&self.id)
            .is_some_and(|w| w.will_wake(waker))
        {
            return Ok(PushEntry::Pending(self));
        }
        if let Some(buf) = self.pool.pop()? {
            return Ok(PushEntry::Ready(buf));
        }
        let entry = self.pool.recheck(waker)?;
        Ok(entry.map_pending(|waker| self.update(waker)))
    }

    fn update(self, waker: Waker) -> Self {
        let old = self
            .pool
            .waiters
            .borrow_mut()
            .pending
            .insert(self.id, waker);
        drop(old);
        self
    }
}

impl Drop for FixedBufWaiter {
    fn drop(&mut self) {
        let mut waiters = self.pool.waiters.borrow_mut();
        waiters.active -= 1;
        let pending = waiters.pending.remove(&self.id);
        drop(waiters);

        // If cancelled after notification, pass the idle slot on.
        if pending.is_none() {
            let available = self.pool.free.borrow().as_ref().map_or(0, VecDeque::len);
            if available != 0 {
                self.pool.notify(available);
            }
        }
    }
}

/// Exclusive access to one fixed slot. Dropping it recycles the slot, or
/// frees its memory if the proactor has already been dropped.
///
/// Fixed operations require the originating proactor. The bytes remain
/// accessible as an ordinary buffer even after that proactor is gone.
#[derive(Debug)]
pub struct FixedRef {
    pool: Rc<Shared>,
    index: u16,
    ptr: BufPtr,
    len: u32,
}

impl Drop for FixedRef {
    fn drop(&mut self) {
        let mut slots = self.pool.free.borrow_mut();
        let Some(free) = slots.as_mut() else {
            drop(slots);
            // SAFETY: The pool is gone and this lease owns the slot.
            unsafe { self.pool.alloc.deallocate(self.ptr, self.pool.size) }
            return;
        };
        free.push_back((self.index, self.ptr));
        let count = free.len();
        drop(slots);

        self.pool.notify(count);
    }
}

impl FixedRef {
    fn new(pool: Rc<Shared>, (index, ptr): Slot) -> Self {
        Self {
            pool,
            index,
            ptr,
            len: 0,
        }
    }

    /// The slot index in the originating pool.
    pub fn index(&self) -> u16 {
        self.index
    }
}

impl Deref for FixedRef {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: SetLen maintains the initialized prefix.
        unsafe { slice::from_raw_parts(self.ptr.as_ptr().cast(), self.len as usize) }
    }
}

impl DerefMut for FixedRef {
    fn deref_mut(&mut self) -> &mut [u8] {
        // SAFETY: The lease exclusively owns this initialized prefix.
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr().cast(), self.len as usize) }
    }
}

impl IoBuf for FixedRef {
    fn as_init(&self) -> &[u8] {
        self
    }
}

impl SetLen for FixedRef {
    unsafe fn set_len(&mut self, len: usize) {
        assert!(len <= self.pool.size as usize);
        self.len = len as u32;
    }
}

impl IoBufMut for FixedRef {
    unsafe fn as_uninit(&mut self) -> &mut [MaybeUninit<u8>] {
        // SAFETY: The lease exclusively owns the underlying buffer.
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), self.pool.size as usize) }
    }
}

mod sealed {
    pub trait Sealed {}
}

/// A fixed buffer or an owned view into it. Views retain the original slot.
pub trait FixedBuf: IoBuf + sealed::Sealed {
    /// The lease backing this view.
    fn fixed_buffer(&self) -> &FixedRef;
}

impl sealed::Sealed for FixedRef {}
impl FixedBuf for FixedRef {
    fn fixed_buffer(&self) -> &FixedRef {
        self
    }
}

impl<B: FixedBuf> sealed::Sealed for Slice<B> {}
impl<B: FixedBuf> FixedBuf for Slice<B> {
    fn fixed_buffer(&self) -> &FixedRef {
        self.as_inner().fixed_buffer()
    }
}

impl<B: FixedBuf> sealed::Sealed for Uninit<B> {}
impl<B: FixedBuf> FixedBuf for Uninit<B> {
    fn fixed_buffer(&self) -> &FixedRef {
        self.as_inner().fixed_buffer()
    }
}
