use std::{
    array,
    fmt::Debug,
    mem::{ManuallyDrop, MaybeUninit, offset_of},
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    ptr::{self, NonNull, drop_in_place},
    sync::atomic::Ordering::*,
    task::{Context, Poll, Waker, ready},
};

use compio_log::{debug, instrument, trace};
use compio_send_wrapper::SendWrapper;

use crate::{
    AtomicPtr, PanicResult, Shared, UnsafeCell,
    console::{SpawnMeta, TaskSpan, WakerOp},
    queue::TaskId,
    task::{
        local::Local,
        remote::Remote,
        state::{State, Strong, Weak},
    },
    util::{panic_guard, transpose},
};

mod local;
mod remote;
mod state;

/// A reference counter pointer to the [`TaskAlloc`].
#[repr(transparent)]
pub(crate) struct Task(NonNull<Header>);

impl Debug for Task {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let id = self.header().id;
        let state = self.header().state.load::<Weak>();
        let shared = self.header().shared.load(Relaxed);
        f.debug_struct("Task")
            .field("id", &id)
            .field("state", &state)
            .field("shared", &shared)
            .finish()
    }
}

/// Allocated part of a task, which contains the future, result and all
/// necessary metadata. A pointer to `TaskAlloc` is always a valid pointer to a
/// `Header`.
#[repr(C)]
struct TaskAlloc<F: Future> {
    header: Header,
    future: UnsafeCell<FutureState<F>>,
}

struct Header {
    id: TaskId,
    state: State,
    vtable: &'static TaskVtable,
    tracker: ManuallyDrop<SendWrapper<()>>,
    shared: AtomicPtr<Shared>,
    waker: UnsafeCell<MaybeUninit<Waker>>,
    /// Zero-sized unless the `console` feature is enabled.
    span: TaskSpan,
}

union FutureState<F: Future> {
    future: ManuallyDrop<F>,
    result: ManuallyDrop<PanicResult<F::Output>>,
}

struct TaskVtable {
    dealloc: unsafe fn(NonNull<Header>),
    run_future: unsafe fn(NonNull<Header>, &mut Context<'_>) -> Poll<()>,
    take_result: unsafe fn(NonNull<Header>, NonNull<()>),
    drop_future: unsafe fn(NonNull<Header>, bool),
}

impl<F: Future + 'static> TaskAlloc<F> {
    const FUT_OFFSET: usize = offset_of!(Self, future);
    const VTABLE: &'static TaskVtable = &TaskVtable {
        dealloc: Self::dealloc,
        run_future: Self::run_future,
        take_result: Self::take_result,
        drop_future: Self::drop_future,
    };

    fn future_cell(header: NonNull<Header>) -> &'static UnsafeCell<FutureState<F>> {
        unsafe {
            &*header
                .byte_add(Self::FUT_OFFSET)
                .cast::<UnsafeCell<FutureState<F>>>()
                .as_ptr()
        }
    }

    unsafe fn run_future(header: NonNull<Header>, cx: &mut Context<'_>) -> Poll<()> {
        let future_cell = Self::future_cell(header);

        // SAFETY:
        // - The caller guarantees that we're pinned
        // - The caller guarantees that we're in the `future` state
        let res = ready!(future_cell.with_mut(|fut_ptr| {
            let fut = unsafe { Pin::new_unchecked(&mut *(*fut_ptr).future) };
            transpose(catch_unwind(AssertUnwindSafe(|| fut.poll(cx))))
        }));

        // SAFETY: The caller guarantees that we're in the `future` state and
        // are on the same thread as the future is created, so it's safe
        // to drop the future
        future_cell.with_mut(|fut_ptr| {
            panic_guard!();
            unsafe { drop_in_place(fut_ptr as *mut F) };
            let new_state = FutureState {
                result: ManuallyDrop::new(res),
            };
            unsafe { ptr::write(fut_ptr, new_state) };
        });

        Poll::Ready(())
    }

    unsafe fn take_result(header: NonNull<Header>, target: NonNull<()>) {
        let future_cell = Self::future_cell(header);

        // SAFETY:
        // - The caller guarantees that we're in the `result` state and
        //   guarantees if the result type is not multithread-safe, this is
        //   called on the same thread as the future is created.
        // - The caller guarantees that the target pointer is valid for writes
        //   and properly aligned for `PanicResult<F::Output>`.
        future_cell.with(|fut_ptr| {
            let fut_ptr = fut_ptr as *const PanicResult<F::Output>;
            unsafe { std::ptr::copy_nonoverlapping(fut_ptr, target.as_ptr().cast(), 1) };
        });
    }

    unsafe fn drop_future(header: NonNull<Header>, has_result: bool) {
        // The future/result types are unwind-unsafe (ManuallyDrop, union).
        // Dropping them during an existing panic could trigger a second panic,
        // which would be UB. Instead, leak the contents during unwinding.
        if ::std::thread::panicking() {
            return;
        }

        let future_cell = Self::future_cell(header);

        future_cell.with_mut(|fut_ptr| {
            crate::panic_guard!();

            if has_result {
                unsafe { drop_in_place::<PanicResult<F::Output>>(fut_ptr as _) };
            } else {
                unsafe { drop_in_place::<F>(fut_ptr as _) };
            }
        });
    }

    unsafe fn dealloc(header: NonNull<Header>) {
        // Unlike `drop_future`, this runs during a panic as well: the header
        // holds the task's span, and leaking it would leave the task running in
        // the console forever. The subscriber is then reentered while
        // unwinding, so a panic inside it aborts rather than unwinds.
        //
        // SAFETY: The caller guarantees that the pointer is valid and properly
        // aligned for `TaskAlloc<F>`, and that no other reference to
        // the allocation exists.
        drop(unsafe { Box::from_raw(header.as_ptr().cast::<TaskAlloc<F>>()) });
    }
}

impl Task {
    pub fn new<F: Future + 'static, const N: usize>(
        id: TaskId,
        shared: NonNull<Shared>,
        tracker: SendWrapper<()>,
        future: F,
        meta: SpawnMeta,
    ) -> [Task; N] {
        let alloc = Box::new(TaskAlloc {
            header: Header {
                id,
                state: State::new::<N>(),
                vtable: TaskAlloc::<F>::VTABLE,
                tracker: ManuallyDrop::new(tracker),
                shared: AtomicPtr::new(shared.as_ptr()),
                waker: UnsafeCell::new(MaybeUninit::uninit()),
                span: TaskSpan::new::<F>(meta),
            },
            future: UnsafeCell::new(FutureState {
                future: ManuallyDrop::new(future),
            }),
        });

        // SAFETY: The pointer was returned by `Box`, which guarantees that it's
        // non-null and properly aligned.
        let ptr = unsafe { NonNull::new_unchecked(Box::into_raw(alloc) as _) };

        array::from_fn(|_| Task(ptr))
    }

    pub unsafe fn from_raw(ptr: *const ()) -> Self {
        Self(NonNull::new(ptr as *mut () as _).expect("Invalid pointer"))
    }

    pub fn as_raw(&self) -> *const () {
        self.0.as_ptr() as _
    }

    pub unsafe fn increment_count(ptr: *const ()) {
        unsafe { &*(ptr as *const Header) }.state.inc();
    }

    /// Record a waker operation of this task for [`tokio-console`].
    ///
    /// This is a no-op unless the `console` feature is enabled.
    ///
    /// # Safety
    ///
    /// `ptr` must point to a live task allocation.
    ///
    /// [`tokio-console`]: crate::console
    #[inline(always)]
    pub(crate) unsafe fn record_waker_op(ptr: *const (), op: WakerOp) {
        unsafe { &*(ptr as *const Header) }.span.waker_op(op);
    }

    pub fn schedule(&self) {
        match self.view() {
            Ok(local) => local.schedule(),
            Err(remote) => remote.schedule(),
        }
    }

    /// Cancel the task.
    ///
    /// If `drop_result` is true, the result will be dropped if it exists.
    pub fn cancel(&self, drop_result: bool) {
        let header = self.header();

        instrument!(compio_log::Level::TRACE,"Task::cancel", id = ?header.id, drop_result);

        self.schedule();
        header.state.set_cancelled();
        if drop_result {
            self.detach();
        }
    }

    pub(crate) fn detach(&self) {
        let header = self.header();
        if header.state.detach().has_result() {
            // SAFETY: Only the join handle can detach. Completion published
            // the result before we detached, so the executor left it for us.
            unsafe { (header.vtable.drop_future)(self.0, true) }
        }
    }

    /// # Safety
    ///
    /// This function can only be called by `Executor` and the task must not be
    /// in completed state.
    pub unsafe fn run(&self) -> Poll<()> {
        let header = self.header();

        instrument!(compio_log::Level::TRACE, "Task::run", id = ?header.id);

        let state = header.state.unschedule();
        if state.is_cancelled() {
            debug!(?state, "Cancelled");
            return Poll::Ready(());
        }

        // The console counts one poll of the task per entry of its span, and
        // measures the time it stays entered as the busy time of the task.
        let _entered = header.span.enter();

        self.with_waker(|waker| {
            let ctx = &mut Context::from_waker(waker);
            trace!("Run future");
            let res = unsafe { (header.vtable.run_future)(self.0, ctx) };
            if res.is_ready() {
                debug!("Task finished");
                let state = header.state.finish_running();
                if !state.is_joinable() {
                    // SAFETY: The handle relinquished the result before we
                    // published it. Only the executor can access it now.
                    unsafe { (header.vtable.drop_future)(self.0, true) };
                    return Poll::Ready(());
                }

                trace!(?state, "Try to wake up JoinHandle");

                // JoinHandle will not set another waker after this check since
                // we have set the state to completed before
                // with Release order: they will either observe it and
                // get the result, or not observe it and enter SETTING_WAKER
                // critical section.
                if state.has_waker() && !state.is_setting_waker() {
                    trace!("Waking up JoinHandle");
                    header
                        .waker
                        .with_mut(|ptr| unsafe { (*ptr).assume_init_ref() }.wake_by_ref());
                }
            } else {
                trace!("Pending");
            }

            res
        })
    }

    /// # Safety
    ///
    /// This function can only be called by `JoinHandle`.
    pub unsafe fn poll<T>(&self, cx: &mut Context<'_>) -> Poll<Option<PanicResult<T>>> {
        match self.view() {
            Ok(local) => unsafe {
                instrument!(compio_log::Level::TRACE, "Task::poll", id = ?self.header().id, remote = false);
                local.poll(cx)
            },
            Err(remote) => unsafe {
                instrument!(compio_log::Level::TRACE, "Task::poll", id = ?self.header().id, remote = true);
                remote.poll(cx)
            },
        }
    }

    // Drop everything inside the allocation, but do not deallocate the memory.
    // This is used when the task is completed or cancelled, and we want to
    // drop the future, result and/or waker, but the memory will be
    // deallocated when the reference count reaches 0.
    //
    // The shared pointer is also set to null to prevent any further scheduling
    // or waker setting.
    //
    // # Safety
    //
    // Can only be called by the Executor once.
    pub unsafe fn drop(&self) {
        instrument!(compio_log::Level::TRACE, "Task::drop", id = ?self.header().id);

        let header = self.header();
        debug_assert!(
            header.tracker.valid(),
            "drop should only be called by Executor"
        );
        let state = header.state.set_dropped();

        header.shared.store(ptr::null_mut(), Release);

        // Dropping the future/result and waker during unwinding on
        // unwind-unsafe types could trigger a second panic. Skip
        // content drops if already panicking.
        if ::std::thread::panicking() {
            trace!("Skipping content drops during panic");
            return;
        }

        if !state.is_completed() {
            trace!("Dropping future");
            // The task has not completed yet, drop future
            unsafe { (header.vtable.drop_future)(self.0, false) };
        }

        // If `JoinHandle` is setting the waker remotely, it'll check the state
        // afterwards and drop the waker. Otherwise, we drop the waker here if
        // it exists.
        if state.has_waker() && !state.is_setting_waker() {
            trace!("Dropping waker");
            crate::panic_guard!();

            header
                .waker
                .with_mut(|ptr| unsafe { drop_in_place(ptr.cast::<Waker>()) });
        }

        trace!("Completed");
    }

    #[cfg(compio_sim)]
    /// Drop the future like [`drop`](Self::drop), but wake the `JoinHandle`
    /// instead of dropping its waker, so that it observes the cancellation.
    ///
    /// # Safety
    ///
    /// Can only be called by the Executor once, instead of `drop`.
    pub unsafe fn kill(&self) {
        instrument!(compio_log::Level::TRACE, "Task::kill", id = ?self.header().id);

        let header = self.header();
        debug_assert!(
            header.tracker.valid(),
            "kill should only be called by Executor"
        );
        let state = header.state.set_dropped();

        header.shared.store(ptr::null_mut(), Release);

        if ::std::thread::panicking() {
            trace!("Skipping content drops during panic");
            return;
        }

        if !state.is_completed() {
            trace!("Dropping future");
            unsafe { (header.vtable.drop_future)(self.0, false) };
        }

        // As in `drop`, a remote `JoinHandle` that is setting its waker checks
        // the state afterwards and sees the cancellation itself.
        if state.has_waker() && !state.is_setting_waker() {
            trace!("Waking up JoinHandle");
            // SAFETY: HAS_WAKER was set and has been cleared by `set_dropped`,
            // so the slot is initialized and nobody else reads it any more.
            let waker = header
                .waker
                .with_mut(|ptr| unsafe { (*ptr).assume_init_read() });
            waker.wake();
        }
    }

    /// Returns true if this Task has been finalized, either because it's been
    /// completed or canceled.
    pub(crate) fn is_finished(&self) -> bool {
        let state = self.header().state.load::<Strong>();
        state.is_completed() || state.is_cancelled()
    }

    /// Wait for wakers to finish scheduling, if any. This is necessary for
    /// `Executor` to drop `Shared` since scheduling requires it.
    pub(crate) fn wait_for_scheduling(&self) {
        let header = self.header();

        // Wait for any ongoing scheduling to complete.
        // We MUST do this to prevent use-after-free when we drop Shared.
        // This is safe in Executor::drop context because:
        // 1. All tasks have been cleared, so no new scheduling from task
        //    execution
        // 2. Only external wakers (from other threads) might still be
        //    scheduling
        // 3. Those wakers will see the null pointer and return early
        // 4. We only need to wait for ones that already loaded the pointer
        while header.state.load::<Strong>().is_scheduling() {
            crate::hint::spin_loop();
        }
    }

    fn header(&self) -> &Header {
        unsafe { self.0.as_ref() }
    }

    #[inline(always)]
    fn view(&self) -> Result<Local<'_>, Remote<'_>> {
        if self.header().tracker.valid() {
            // SAFETY: We have checked that the tracker is valid, so this must
            // be the same thread as the task allocation is created
            // on.
            Ok(unsafe { Local::new(self.0) })
        } else {
            Err(Remote::new(self.0))
        }
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        let header = self.header();
        let state = header.state.dec();
        trace!(?state, "Task dropped");
        if state.count() > 1 {
            return;
        };

        // The future/result and waker types are unwind-unsafe (ManuallyDrop in
        // union, MaybeUninit). Dropping them during an existing panic could
        // trigger a second panic, which would be UB. Skip content drops but
        // still deallocate the memory, since dealloc does not run destructors
        // on the inner types. (It does run the one of the task span of the
        // `console` feature, which is wanted: the console would otherwise show
        // the task as running forever.)
        if ::std::thread::panicking() {
            unsafe { (header.vtable.dealloc)(self.0) }
            return;
        }

        crate::panic_guard!();

        debug_assert!(state.is_completed() | state.is_cancelled());
        debug_assert!(!state.is_setting_waker());
        debug_assert!(!state.has_waker());

        debug_assert!(!state.has_result());

        trace!("Task deallocated");
        // SAFETY: We have checked that the reference count is 0, so no other
        // reference to the allocation exists and we can safely
        // deallocate it; and deallocation is thread-safe since we're
        // not touching anything inside (dropping).
        unsafe { (header.vtable.dealloc)(self.0) }
    }
}

#[cfg(test)]
mod test {
    use std::mem::needs_drop;

    use super::*;

    struct NeedsDrop {
        _str: String,
    }

    impl Future for NeedsDrop {
        type Output = ();

        fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
            Poll::Ready(())
        }
    }

    /// All dropping is handled manually by [`Executor`], and the memory is
    /// deallocated by [`Task`].
    ///
    /// The `console` feature is the one exception: it puts a `tracing` span in
    /// the header, which is dropped along with the allocation by
    /// [`TaskAlloc::dealloc`]. Asserting the difference rather than skipping
    /// the assertion keeps it meaningful in both configurations.
    ///
    /// [`Executor`]: crate::Executor
    const _: () = assert!(needs_drop::<TaskAlloc<NeedsDrop>>() == cfg!(feature = "console"));
}
