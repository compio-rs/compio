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
use crossbeam_queue::ArrayQueue;
pub use join_handle::{JoinError, JoinHandle, ResumeUnwind};
use util::panic_guard;

cfg_select! {
    loom => {
        use loom::{cell::UnsafeCell, hint, sync::atomic::*, thread::yield_now};
    }
    _ => {
        use std::{hint, sync::atomic::*, thread::yield_now};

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

/// A dual-queue executor optimized for singlethreaded usecase, with support for
/// multithreaded wakes.
///
/// Same-thread wakes ([`Waker::wake`]) will schedule tasks within the queue
/// directly; cross-thread wakes will send task id's to a channel, and
/// piggybacked to singlethreaded wakes or ticks. This ensures maximum
/// performance for singlethreaded scenario at the trade-off of worse tail
/// latency for multithreaded wake-ups.
///
/// Optionally, all [`Waker`]s generated from this executor can contain an extra
/// data, parameterized as `E`.
///
/// [`Waker`]: std::task::Waker
/// [`Waker::wake`]: std::task::Waker::wake
#[derive(Debug)]
pub struct Executor {
    ptr: NonNull<Shared>,
    config: ExecutorConfig,
    poll_limit: Cell<u32>,
    tick_interval: Option<Duration>,
}

/// Configuration for [`Executor`].
#[derive(Debug, Clone)]
pub struct ExecutorConfig {
    /// The size of the sync queue, which holds task id's for cross-thread
    /// wakes.
    ///
    /// This is fixed and will create backpressure when full.
    pub sync_queue_size: usize,

    /// The size of the local queues, which hold tasks for same-thread
    /// execution.
    ///
    /// This is dynamically resized to avoid blocking.
    pub local_queue_size: usize,

    /// The maximum number of hot tasks to run in each tick.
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
            sync_queue_size: 64,
            local_queue_size: 64,
            max_interval: 61,
            waker: None,
        }
    }
}

pub(crate) struct Shared {
    waker: Option<Waker>,
    sync: ArrayQueue<TaskId>,
    pending: AtomicUsize,
    queue: SendWrapper<TaskQueue>,
}

impl Shared {
    /// Drain cross-thread wakes, skipping the `SeqCst` empty check in
    /// [`ArrayQueue::pop`] when no wakes are pending.
    #[inline]
    fn drain_sync(&self, mut consume: impl FnMut(TaskId)) {
        if self.pending.load(Ordering::Acquire) == 0 {
            return;
        }

        let mut drained = 0;
        while let Some(id) = self.sync.pop() {
            consume(id);
            drained += 1;
        }

        // Producers reserve before pushing. Even when clearing the executor,
        // subtract only the wakes we actually popped.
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
    pub fn with_config(mut config: ExecutorConfig) -> Self {
        let ptr = Box::into_raw(Box::new(Shared {
            waker: config.waker.take(),
            sync: ArrayQueue::new(config.sync_queue_size),
            pending: AtomicUsize::new(0),
            queue: SendWrapper::new(TaskQueue::new(config.local_queue_size)),
        }));

        Self {
            poll_limit: Cell::new(config.max_interval),
            tick_interval: None,
            config,
            ptr: unsafe { NonNull::new_unchecked(ptr) },
        }
    }

    /// Set the target time spent polling tasks per [`tick`](Self::tick).
    ///
    /// `None`, the default, keeps the poll limit fixed at [`max_interval`].
    /// Otherwise the executor adjusts it up to [`max_interval`], measured with
    /// [`Instant::now`]. The target is not a deadline: a running task cannot
    /// be preempted.
    ///
    /// `Some` restarts adaptation at one poll. A zero duration keeps the
    /// limit at one poll. `None` restores the configured maximum.
    ///
    /// [`max_interval`]: ExecutorConfig::max_interval
    pub fn set_tick_interval(&mut self, target: Option<Duration>) {
        self.poll_limit.set(if target.is_some() {
            self.config.max_interval.min(1)
        } else {
            self.config.max_interval
        });
        self.tick_interval = target.filter(|t| self.config.max_interval > 1 && !t.is_zero());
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
        // SAFETY: Executor cannot be sent to ther thread
        let queue = unsafe { shared.queue.get_unchecked() };
        let task = queue.insert(self.ptr, tracker, fut, meta);

        JoinHandle::new(task)
    }

    /// Retrieve all sync tasks, schedule those to the tail of `hot` queue
    /// and run at most [`max_interval`] tasks. A [tick interval] can end the
    /// tick earlier.
    ///
    /// Running start with `hot` tasks, then `cold` ones. Finished tasks will
    /// be pushed back to tail of `cold` queue.
    ///
    /// Return whether there are still hot tasks after the tick.
    ///
    /// [`max_interval`]: ExecutorConfig::max_interval
    /// [tick interval]: Self::set_tick_interval
    pub fn tick(&self) -> bool {
        let queue = self.queue();
        self.shared().drain_sync(|id| queue.make_hot(id));

        let limit = self.poll_limit.get();
        if let Some(target) = self.tick_interval {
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
        // Recheck the clock in small batches so a sudden increase in poll
        // cost can end the tick before we reach the previous poll limit.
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
            self.poll_limit.set((next as u32).max(1));
        } else if polls == limit && limit < self.config.max_interval && elapsed < target / 2 {
            // Grow only when another batch of this size would also fit.
            self.poll_limit
                .set(limit.saturating_mul(2).min(self.config.max_interval));
        }
    }

    fn run(queue: &TaskQueue, limit: u32) -> u32 {
        for polls in 0..limit {
            let Some(id) = queue.hot_head() else {
                return polls;
            };

            queue.make_cold(id);

            let task = queue.take(id).expect("Task was not reset back");
            // SAFETY: Only the owning executor polls this task. Completed
            // tasks are removed from the queue before they can be run again.
            let res = unsafe { task.run() };

            if res.is_ready() {
                // SAFETY: We're removing it soon, so drop will only be called
                // once. The shared pointer is kept valid until the Executor is
                // dropped, to avoid use-after-free issues with concurrent
                // wakers.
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

    /// Clear the executor, drop all tasks.
    ///
    /// This should be called only in context of the runtime, if any future may
    /// use it. Any panic happened during dropping the future will cause the
    /// process to abort. If this was not called before dropping, all tasks will
    /// be leakded.
    pub fn clear(&self) {
        instrument!(compio_log::Level::TRACE, "Executor::drop");
        trace!("Dropping Executor");

        self.shared().drain_sync(|_| {});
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
