//! Executor for compio runtime.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![allow(unused_features)]
#![warn(missing_docs)]
#![deny(rustdoc::broken_intra_doc_links)]
#![doc(
    html_logo_url = "https://github.com/compio-rs/compio-logo/raw/refs/heads/master/generated/colored-bold.svg"
)]
#![doc(
    html_favicon_url = "https://github.com/compio-rs/compio-logo/raw/refs/heads/master/generated/colored-bold.svg"
)]

use std::{
    any::Any,
    cell::Cell,
    fmt::Debug,
    ptr::NonNull,
    task::Waker,
    time::{Duration, Instant},
};

use crate::queue::{TaskId, TaskQueue};

pub mod console;
mod join_handle;
mod queue;
mod task;
mod util;
mod waker;

use compio_log::{instrument, trace};
use compio_send_wrapper::SendWrapper;
pub use console::SpawnMeta;
use crossbeam_queue::SegQueue;
pub use join_handle::{JoinError, JoinHandle, ResumeUnwind};
use util::panic_guard;

cfg_select! {
    loom => {
        use loom::{cell::UnsafeCell, hint, sync::atomic::*};
    }
    _ => {
        use std::{hint, sync::atomic::*};

        #[repr(transparent)]
        struct UnsafeCell<T>(std::cell::UnsafeCell<T>);

        impl<T> UnsafeCell<T> {
            pub fn new(value: T) -> Self {
                Self(std::cell::UnsafeCell::new(value))
            }

            #[inline(always)]
            pub fn with_mut<F, R>(&self, f: F) -> R
            where
                F: FnOnce(*mut T) -> R,
            {
                f(self.0.get())
            }

            #[inline(always)]
            pub fn with<F, R>(&self, f: F) -> R
            where
                F: FnOnce(*const T) -> R,
            {
                f(self.0.get())
            }
        }
    }
}

pub(crate) type PanicResult<T> = Result<T, Panic>;
pub(crate) type Panic = Box<dyn Any + Send + 'static>;

/// A single-threaded executor with support for cross-thread wakes.
///
/// Same-thread wakes ([`Waker::wake`]) enqueue tasks directly. Cross-thread
/// wakes send task IDs to a separate queue that is drained at the start of
/// each tick and on same-thread wakes.
///
/// [`Waker`]: std::task::Waker
/// [`Waker::wake`]: std::task::Waker::wake
#[derive(Debug)]
pub struct Executor {
    ptr: NonNull<Shared>,
    max_interval: u32,
    interval: Cell<u32>,
    tick_budget: Option<Duration>,
}

/// Configuration for [`Executor`].
#[derive(Debug, Clone)]
pub struct ExecutorConfig {
    /// The initial capacity of the local task queue.
    ///
    /// This is dynamically resized to avoid blocking.
    pub local_queue_size: usize,

    /// The maximum number of task polls in each tick.
    pub max_interval: u32,

    /// A waker to be woken when a task is scheduled.
    ///
    /// This is useful for waking up drivers that switch to kernel state when
    /// idle.
    pub waker: Option<Waker>,
}

impl Default for ExecutorConfig {
    fn default() -> Self {
        Self {
            local_queue_size: 64,
            max_interval: 61,
            waker: None,
        }
    }
}

pub(crate) struct Shared {
    waker: Option<Waker>,
    sync: SegQueue<TaskId>,
    pending: AtomicUsize,
    queue: SendWrapper<TaskQueue>,
}

impl Shared {
    /// Drain all pending cross-thread wakes into the local hot `queue`.
    ///
    /// Skips the expensive [`SegQueue::pop`] entirely when nothing has been
    /// pushed, using a single relaxed-ish load of [`Shared::pending`] instead
    /// of crossbeam's `SeqCst` empty check.
    #[inline]
    pub(crate) fn drain_sync(&self, queue: &TaskQueue) {
        if self.pending.load(Ordering::Acquire) == 0 {
            return;
        }

        let mut drained: usize = 0;
        while let Some(id) = self.sync.pop() {
            queue.make_hot(id);
            drained += 1;
        }

        if drained != 0 {
            self.pending.fetch_sub(drained, Ordering::Release);
        }
    }
}

impl Executor {
    /// Create a new executor.
    pub fn new() -> Self {
        Self::with_config(ExecutorConfig::default())
    }

    /// Create a new executor with config.
    pub fn with_config(config: ExecutorConfig) -> Self {
        let ptr = Box::into_raw(Box::new(Shared {
            waker: config.waker,
            sync: SegQueue::new(),
            pending: AtomicUsize::new(0),
            queue: SendWrapper::new(TaskQueue::new(config.local_queue_size)),
        }));

        Self {
            ptr: unsafe { NonNull::new_unchecked(ptr) },
            max_interval: config.max_interval,
            interval: Cell::new(config.max_interval),
            tick_budget: None,
        }
    }

    /// Target a duration for polling ready tasks in each [`tick`](Self::tick).
    ///
    /// Start with one poll and adjust subsequent ticks up to
    /// [`max_interval`](ExecutorConfig::max_interval). A tick can exceed the
    /// target because tasks are not preempted. A zero budget keeps the limit at
    /// one poll. `None` restores the fixed limit.
    pub fn set_tick_budget(&mut self, target: Option<Duration>) {
        self.interval.set(if target.is_some() {
            self.max_interval.min(1)
        } else {
            self.max_interval
        });
        self.tick_budget = target.filter(|t| self.max_interval > 1 && !t.is_zero());
    }

    /// Spawn a future onto the executor.
    #[track_caller]
    pub fn spawn<F: Future + 'static>(&self, fut: F) -> JoinHandle<F::Output> {
        self.spawn_at(fut, SpawnMeta::capture())
    }

    /// Spawn a future onto the executor, attributing it to `meta`.
    ///
    /// This is only useful for wrappers around [`spawn`] that want
    /// [`tokio-console`] to blame their own caller instead of themselves;
    /// [`SpawnMeta`] is a zero-sized no-op without the `console` feature.
    ///
    /// [`spawn`]: Self::spawn
    /// [`tokio-console`]: crate::console
    pub fn spawn_at<F: Future + 'static>(&self, fut: F, meta: SpawnMeta) -> JoinHandle<F::Output> {
        let shared = self.shared();
        let tracker = shared.queue.tracker();
        // SAFETY: The executor cannot be sent to another thread.
        let queue = unsafe { shared.queue.get_unchecked() };
        let task = queue.insert(self.ptr, tracker, fut, meta);

        JoinHandle::new(task)
    }

    /// Append cross-thread wakes to the ready queue and poll tasks in FIFO
    /// order up to [`max_interval`] times. A [tick budget](Self::set_tick_budget)
    /// can end the tick earlier.
    ///
    /// Return whether the ready queue is still nonempty after the tick.
    ///
    /// [`max_interval`]: ExecutorConfig::max_interval
    pub fn tick(&self) -> bool {
        let queue = self.queue();
        self.shared().drain_sync(queue);

        let limit = self.interval.get();
        if let Some(target) = self.tick_budget {
            if !queue.has_hot() {
                return false;
            }
            self.run_adaptive(queue, limit, target);
        } else if Self::run(queue, limit) < limit {
            return false;
        }

        queue.has_hot()
    }

    fn run_adaptive(&self, queue: &TaskQueue, limit: u32, target: Duration) {
        // A sudden increase in poll cost should not consume the entire
        // previous interval. Amortize each clock read over a short batch.
        const BATCH: u32 = 8;

        let start = Instant::now();
        let mut polls = 0;
        let elapsed = loop {
            let batch = (limit - polls).min(BATCH);
            let ran = Self::run(queue, batch);
            polls += ran;
            let elapsed = start.elapsed();
            if ran < batch || polls == limit || elapsed >= target {
                break elapsed;
            }
        };

        if elapsed > target && limit > 1 {
            // Estimate how many polls fit, even if the queue emptied early.
            let next = target.as_nanos() * u128::from(polls) / elapsed.as_nanos();
            self.interval.set((next as u32).max(1));
        } else if polls == limit && limit < self.max_interval && elapsed < target / 2 {
            // Grow only when another batch of this size would also fit.
            self.interval
                .set(limit.saturating_mul(2).min(self.max_interval));
        }
    }

    fn run(queue: &TaskQueue, limit: u32) -> u32 {
        for polls in 0..limit {
            let Some((id, task)) = queue.pop_hot() else {
                return polls;
            };

            // SAFETY: Only the owning executor polls this task. Completed
            // tasks are removed from the queue before they can be run again.
            let res = unsafe { task.run() };

            if res.is_ready() {
                // SAFETY: The owning executor removes this task after its
                // final poll and never calls `Task::drop` on it again.
                unsafe { task.drop() };
                queue.remove(id);
            } else {
                queue.reset(id, task);
            }
        }

        limit
    }

    /// Check if there's still scheduled task that needs to be ran.
    #[doc(hidden)]
    pub fn has_task(&self) -> bool {
        self.queue().has_hot()
    }

    /// Returns the number of alive tasks in the executor.
    ///
    /// A task is alive from the moment it is spawned until the [`tick`] where
    /// it completes or where its cancellation is processed. It does not
    /// matter whether the task is scheduled to run or waiting to be woken.
    ///
    /// [`tick`]: Self::tick
    pub fn num_alive_tasks(&self) -> usize {
        self.queue().len()
    }

    /// Clear the executor, drop all tasks.
    ///
    /// This should be called only in context of the runtime, if any future may
    /// use it. Any panic happened during dropping the future will cause the
    /// process to abort. If this was not called before dropping, all tasks will
    /// be leakded.
    pub fn clear(&self) {
        instrument!(compio_log::Level::TRACE, "Executor::drop");
        trace!("Dropping Executor");

        while self.shared().sync.pop().is_some() {}
        unsafe { self.queue().clear() };
    }

    #[inline(always)]
    fn shared(&self) -> &Shared {
        unsafe { self.ptr.as_ref() }
    }

    #[inline(always)]
    fn queue(&self) -> &TaskQueue {
        // SAFETY: Executor is single threaded
        unsafe { self.shared().queue.get_unchecked() }
    }
}

impl Drop for Executor {
    fn drop(&mut self) {
        self.clear();
        unsafe { drop(Box::from_raw(self.ptr.as_ptr())) };
    }
}

impl Default for Executor {
    fn default() -> Self {
        Self::new()
    }
}
