use std::{
    alloc::{self, Layout},
    mem::MaybeUninit,
    ptr::NonNull,
};

/// Trait used to allocate buffers for compio-driver's buffer pool.
///
/// Default implementation is [`BoxAllocator`].
///
/// Messages received by `RecvMsgMulti` put ancillary data at a fixed offset of
/// a buffer, so a pool used for them needs buffers aligned to at least 8 bytes.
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

/// Default implementation of [`BufferAllocator`], with the global allocator
/// and 16-byte alignment.
pub struct BoxAllocator;

impl BoxAllocator {
    fn layout(len: u32) -> Layout {
        Layout::from_size_align(len.max(1) as usize, 16).expect("buffer layout is valid")
    }
}

impl BufferAllocator for BoxAllocator {
    fn allocate(len: u32) -> NonNull<MaybeUninit<u8>> {
        let layout = Self::layout(len);
        // SAFETY: The layout has a nonzero size.
        let ptr = unsafe { alloc::alloc(layout) };
        NonNull::new(ptr.cast()).unwrap_or_else(|| alloc::handle_alloc_error(layout))
    }

    unsafe fn deallocate(ptr: NonNull<MaybeUninit<u8>>, len: u32) {
        // SAFETY: Caller guarantees the pointer was allocated by us with `len`
        unsafe { alloc::dealloc(ptr.as_ptr().cast(), Self::layout(len)) }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct BufferAlloc {
    allocate: fn(u32) -> BufPtr,
    deallocate: unsafe fn(BufPtr, u32),
}

impl BufferAlloc {
    pub fn new<A: BufferAllocator>() -> Self {
        Self {
            allocate: A::allocate,
            deallocate: A::deallocate,
        }
    }

    pub(crate) fn allocate(self, len: u32) -> BufPtr {
        (self.allocate)(len)
    }

    /// # Safety
    /// `ptr` must be a live allocation from this allocator with length `len`.
    pub(crate) unsafe fn deallocate(self, ptr: BufPtr, len: u32) {
        // SAFETY: The caller guarantees the allocation and length match.
        unsafe { (self.deallocate)(ptr, len) }
    }
}

/// A buffer pointer without length part.
pub(crate) type BufPtr = NonNull<MaybeUninit<u8>>;
