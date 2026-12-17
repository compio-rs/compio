use std::{
    marker::PhantomData,
    mem::MaybeUninit,
    ptr::NonNull,
    sync::atomic::Ordering::*,
    task::{Context, Poll, Waker},
};

use compio_log::{instrument, trace};

use crate::{
    PanicResult,
    task::{
        Header,
        state::{Snapshot, Strong, Weak},
    },
};

/// A local view into the task allocation, which enables some optimizations.
#[repr(transparent)]
pub(super) struct Local<'a> {
    ptr: NonNull<Header>,
    marker: PhantomData<&'a Header>,
}

impl<'a> Local<'a> {
    /// # Safety
    ///
    /// The caller must guarantee that this is created on the same thread as the
    /// task allocation.
    #[inline(always)]
    pub unsafe fn new(ptr: NonNull<Header>) -> Self {
        Self {
            ptr,
            marker: PhantomData,
        }
    }

    pub fn schedule(&self) {
        instrument!(compio_log::Level::TRACE, "Local::schedule", id = ?self.header().id);

        // Load shared pointer atomically - it may be null if cancelled
        // `Relaxed` is fine here since we're on the same thread as `Executor`,
        // there's no way to schedule as task while it's being dropped
        let Some(shared) = (unsafe { self.header().shared.load(Relaxed).as_ref() }) else {
            trace!("Executor dropped");
            return;
        };

        trace!("Not dropped");

        // SAFETY: Type invariant
        let queue = unsafe { shared.queue.get_unchecked() };
        // Piggyback any pending cross-thread wakes. The fast-path guard inside
        // avoids touching the sync queue at all when none are pending, which
        // is the common case for single-threaded workloads.
        shared.drain_sync(|id| queue.make_hot(id));

        trace!(id = ?self.header().id, "Scheduling self");

        queue.make_hot(self.header().id);

        if let Some(ref waker) = shared.waker {
            waker.wake_by_ref()
        }
    }

    pub unsafe fn poll<T>(&self, cx: &mut Context<'_>) -> Poll<Option<PanicResult<T>>> {
        let state = self.register(cx.waker());
        trace!(?state);

        debug_assert!(state.has_result() || !state.is_completed() || state.is_cancelled());

        // The task is completed, take the result
        if state.has_result() {
            self.header().state.set_has_result::<Strong, false>();

            let mut res = MaybeUninit::<PanicResult<T>>::uninit();
            let target = NonNull::from_mut(&mut res).cast();
            unsafe { (self.header().vtable.take_result)(self.ptr, target) };

            return Poll::Ready(Some(unsafe { res.assume_init() }));
        }

        // The task is cancelled without result, return None
        if state.is_cancelled() {
            return Poll::Ready(None);
        }

        Poll::Pending
    }

    fn register(&self, waker: &Waker) -> Snapshot {
        let state = self.state();
        if state.is_completed() || state.is_cancelled() {
            return state;
        }

        let slot = &self.header().waker;
        if state.has_waker()
            && slot.with(|ptr| {
                // SAFETY: The local slot is initialized and `will_wake` cannot
                // reenter.
                waker.will_wake(unsafe { (*ptr).assume_init_ref() })
            })
        {
            return state;
        }

        // Both cloning and dropping a waker can run or clear the executor.
        // Keep those callbacks outside the slot borrow and recheck after each.
        crate::panic_guard!();
        let waker = waker.clone();
        let state = self.state();
        if state.is_completed() || state.is_cancelled() {
            return state;
        }

        if state.has_waker() {
            // SAFETY: The initialized slot stays published throughout the swap.
            let old = slot.with_mut(|ptr| unsafe { ptr.cast::<Waker>().replace(waker) });
            drop(old);
            self.state()
        } else {
            // SAFETY: The local handle is the only writer and the slot is
            // empty.
            slot.with_mut(|ptr| unsafe { ptr.write(MaybeUninit::new(waker)) });
            self.header().state.set_has_waker::<Weak, true>();
            state
        }
    }

    fn header(&self) -> &Header {
        unsafe { self.ptr.as_ref() }
    }

    fn state(&self) -> Snapshot {
        self.header().state.load::<Weak>()
    }
}
