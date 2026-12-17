use std::{
    marker::PhantomData,
    mem::MaybeUninit,
    ptr::NonNull,
    sync::atomic::Ordering,
    task::{Context, Poll, Waker},
};

use compio_log::{instrument, trace};

use crate::{
    PanicResult,
    task::{
        Header,
        state::{Snapshot, Strong},
    },
};

/// A remote view into the task allocation, which is used when the [`Task`]
/// is accessed from a different thread than it's created on.
#[repr(transparent)]
pub(super) struct Remote<'a> {
    ptr: NonNull<Header>,
    marker: PhantomData<&'a Header>,
}

impl<'a> Remote<'a> {
    pub fn new(ptr: NonNull<Header>) -> Self {
        Self {
            ptr,
            marker: PhantomData,
        }
    }

    pub fn schedule(&self) {
        instrument!(compio_log::Level::TRACE, "Remote::schedule", id = ?self.header().id);

        let state = self.header().state.start_scheduling();

        trace!(?state);

        if state.is_scheduled() || state.is_completed() || state.is_cancelled() {
            self.header().state.finish_scheduling();
            return;
        }

        // Load shared pointer - it should always be valid since we keep it
        // until Executor drops
        let Some(shared) = (unsafe { self.header().shared.load(Ordering::Acquire).as_ref() })
        else {
            self.header().state.finish_scheduling();
            return;
        };

        crate::panic_guard!(skip_if_unwinding);

        // Reserve a pending slot *before* pushing so the consumer's fast-path
        // counter is always an upper bound on the queued items and its
        // `fetch_sub` can never underflow.
        shared.pending.fetch_add(1, Ordering::Release);

        let mut notified = false;
        while shared.sync.push(self.header().id).is_err() {
            if !notified && let Some(ref waker) = shared.waker {
                waker.wake_by_ref();
                notified = true;
            } else if self.header().state.load::<Strong>().is_cancelled() {
                // Bailing out without pushing: release the reservation.
                shared.pending.fetch_sub(1, Ordering::Release);
                self.header().state.finish_scheduling();
                return;
            } else {
                crate::yield_now()
            }
        }
        if !notified && let Some(ref waker) = shared.waker {
            waker.wake_by_ref();
        }

        self.header().state.finish_scheduling();
    }

    pub unsafe fn poll<T>(&self, cx: &mut Context<'_>) -> Poll<Option<PanicResult<T>>> {
        let header = self.header();
        let mut state = header.state.load::<Strong>();
        if !state.is_completed() && !state.is_cancelled() {
            state = self.register(cx.waker());
        }

        trace!(?state);
        debug_assert!(state.has_result() || state.is_cancelled() || !state.is_completed());

        if state.has_result() {
            header.state.set_has_result::<Strong, false>();

            let mut res = MaybeUninit::<PanicResult<T>>::uninit();
            let target = NonNull::from_mut(&mut res).cast();
            // SAFETY: This join handle is the sole consumer of the published
            // result, and the caller guarantees that its output type is T.
            unsafe { (header.vtable.take_result)(self.ptr, target) };
            // SAFETY: `take_result` initialized the result above.
            Poll::Ready(Some(unsafe { res.assume_init() }))
        } else if state.is_cancelled() {
            Poll::Ready(None)
        } else {
            Poll::Pending
        }
    }

    fn register(&self, waker: &Waker) -> Snapshot {
        let header = self.header();
        let state = header.state.start_setting_waker();
        if state.is_completed() || state.is_cancelled() {
            // The executor may already be waking the previous waker.
            return self.finish_register(state.has_waker());
        }

        header.waker.with_mut(|ptr| {
            crate::panic_guard!();

            // SAFETY: We entered SETTING_WAKER before completion, so the
            // executor cannot access the slot until we finish registration.
            let slot = unsafe { &mut *ptr };
            if state.has_waker() {
                // SAFETY: HAS_WAKER means the slot is initialized.
                unsafe { slot.assume_init_mut() }.clone_from(waker);
            } else {
                slot.write(waker.clone());
            }
        });

        self.finish_register(true)
    }

    fn finish_register(&self, has_waker: bool) -> Snapshot {
        let header = self.header();
        // Completion skips the wake during SETTING_WAKER. The same atomic
        // operation that publishes the waker must check for that completion.
        let state = header.state.finish_setting_waker(has_waker);
        if has_waker && state.is_cancelled() {
            crate::panic_guard!();
            header.state.set_has_waker::<Strong, false>();
            // SAFETY: Only executor teardown can cancel while the handle is
            // being polled. It saw SETTING_WAKER and left us the initialized
            // slot. The waker itself may hold the last other task reference.
            let waker = header
                .waker
                .with_mut(|ptr| unsafe { (*ptr).assume_init_read() });
            drop(waker);
        }
        state
    }

    fn header(&self) -> &Header {
        unsafe { self.ptr.as_ref() }
    }
}
