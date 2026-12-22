use std::{
    cell::RefCell,
    collections::VecDeque,
    io,
    mem::MaybeUninit,
    ops::{Deref, DerefMut},
    rc::Rc,
    slice,
};

use compio_buf::{IoBuf, IoBufMut, SetLen, Slice, Uninit};

use crate::{
    BoxAllocator, BufferAllocator, Driver,
    buffer_alloc::{BufPtr, BufferAlloc},
};

type Queue = VecDeque<(u16, BufPtr)>;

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

    // None once the owning pool has released its idle slots.
    free: RefCell<Option<Queue>>,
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
            free: RefCell::new(Some(Queue::with_capacity(self.count.into()))),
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
    pub(super) fn pop(&mut self, driver: &mut Driver) -> io::Result<FixedRef> {
        loop {
            match self {
                Self::Empty => return Err(io::ErrorKind::NotFound.into()),
                Self::Uninit(builder) => {
                    let pool = builder.build()?;
                    self.init(driver, pool)?;
                }
                Self::Init(pool) => return pool.pop(),
            }
        }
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

    fn pop(&self) -> io::Result<FixedRef> {
        let shared = &self.0;
        let (index, ptr) = shared
            .free
            .borrow_mut()
            .as_mut()
            .unwrap()
            .pop_front()
            .ok_or(io::ErrorKind::ResourceBusy)?;
        Ok(FixedRef {
            pool: Rc::clone(shared),
            index,
            ptr,
            len: 0,
        })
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
        if let Some(free) = self.pool.free.borrow_mut().as_mut() {
            free.push_back((self.index, self.ptr));
            return;
        }
        // SAFETY: The pool is gone and this lease owns the slot.
        unsafe { self.pool.alloc.deallocate(self.ptr, self.pool.size) }
    }
}

impl FixedRef {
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
