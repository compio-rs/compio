//! The compio runtime.
//!
//! ```
//! let ans = compio_runtime::Runtime::new().unwrap().block_on(async {
//!     println!("Hello world!");
//!     42
//! });
//! assert_eq!(ans, 42);
//! ```

#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(feature = "current_thread_id", feature(current_thread_id))]
#![cfg_attr(feature = "read_buf", feature(read_buf, core_io_borrowed_buf))]
#![allow(unused_features)]
#![warn(missing_docs)]
#![deny(rustdoc::broken_intra_doc_links)]
#![doc(
    html_logo_url = "https://github.com/compio-rs/compio-logo/raw/refs/heads/master/generated/colored-bold.svg"
)]
#![doc(
    html_favicon_url = "https://github.com/compio-rs/compio-logo/raw/refs/heads/master/generated/colored-bold.svg"
)]

mod affinity;
mod attacher;
mod cancel;
mod future;
mod waker;

pub mod fd;

#[cfg(feature = "time")]
pub mod time;

use std::{
    cell::RefCell,
    collections::HashSet,
    fmt::Debug,
    future::Future,
    io,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    rc::Rc,
    sync::Arc,
    task::{Context, Poll, Waker},
    time::Duration,
};

use compio_driver::{AsRawFd, DriverType, OpCode, Proactor, ProactorBuilder, RawFd};
pub use compio_driver::{BufferPool, ErrorExt, FixedBuf, FixedPool, FixedPoolBuilder, FixedRef};
pub use compio_executor::{Clock, JoinError, JoinHandle, ResumeUnwind, SpawnMeta, Timer, console};
use compio_executor::{Executor, ExecutorConfig};
#[cfg(compio_sim)]
#[cfg_attr(docsrs, doc(cfg(compio_sim)))]
pub use compio_executor::{Scheduler, SchedulerFactory, TaskGroup, TaskKey};
use compio_log::{debug, instrument};

use crate::affinity::bind_to_cpu_set;
#[cfg(feature = "time")]
use crate::time::TimerRuntime;
pub use crate::{attacher::*, cancel::CancelToken, future::*};

scoped_tls::scoped_thread_local!(static CURRENT_RUNTIME: Runtime);

#[cold]
fn not_in_compio_runtime() -> ! {
    panic!("not in a compio runtime")
}

/// The async runtime of compio.
///
/// It is a thread-local runtime, meaning it cannot be sent to other threads.
#[derive(Clone)]
pub struct Runtime {
    scheduler: Rc<Tasks>,
    driver: Rc<RefCell<Proactor>>,
    #[cfg(feature = "time")]
    timer_runtime: Rc<RefCell<TimerRuntime>>,
}

struct Tasks {
    executor: Executor,
    deferred: RefCell<Vec<Waker>>,
}

impl Tasks {
    fn wake_deferred(&self) {
        let mut wakers = {
            let mut deferred = self.deferred.borrow_mut();
            if deferred.is_empty() {
                return;
            }
            std::mem::take(&mut *deferred)
        };

        // A waker may reenter the runtime. Leave any newly deferred wakes
        // queued for the next driver poll.
        for waker in wakers.drain(..) {
            waker.wake();
        }

        let mut deferred = self.deferred.borrow_mut();
        if deferred.capacity() == 0 {
            *deferred = wakers;
        }
    }

    fn clear(&self) {
        self.executor.clear();
        drop(self.deferred.take());
    }
}

impl Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = f.debug_struct("Runtime");
        s.field("executor", &self.scheduler.executor);
        s.field("driver", &"...");
        #[cfg(feature = "time")]
        s.field("timer_runtime", &"...");
        s.finish()
    }
}

impl Runtime {
    /// Create [`Runtime`] with default config.
    pub fn new() -> io::Result<Self> {
        Self::builder().build()
    }

    /// Create a builder for [`Runtime`].
    pub fn builder() -> RuntimeBuilder {
        RuntimeBuilder::new()
    }

    /// The current driver type.
    pub fn driver_type(&self) -> DriverType {
        self.driver.borrow().driver_type()
    }

    /// Try to perform a function on the current runtime, and if no runtime is
    /// running, return the function back.
    pub fn try_with_current<T, F: FnOnce(&Self) -> T>(f: F) -> Result<T, F> {
        if CURRENT_RUNTIME.is_set() {
            Ok(CURRENT_RUNTIME.with(f))
        } else {
            Err(f)
        }
    }

    /// Perform a function on the current runtime.
    ///
    /// ## Panics
    ///
    /// This method will panic if there is no running [`Runtime`].
    pub fn with_current<T, F: FnOnce(&Self) -> T>(f: F) -> T {
        if CURRENT_RUNTIME.is_set() {
            CURRENT_RUNTIME.with(f)
        } else {
            not_in_compio_runtime()
        }
    }

    /// Try to get the current runtime, and if no runtime is running, return
    /// `None`.
    pub fn try_current() -> Option<Self> {
        if CURRENT_RUNTIME.is_set() {
            Some(CURRENT_RUNTIME.with(|r| r.clone()))
        } else {
            None
        }
    }

    /// Get the current runtime.
    ///
    /// # Panics
    ///
    /// This method will panic if there is no running [`Runtime`].
    pub fn current() -> Self {
        if CURRENT_RUNTIME.is_set() {
            CURRENT_RUNTIME.with(|r| r.clone())
        } else {
            not_in_compio_runtime()
        }
    }

    /// Set this runtime as current runtime, and perform a function in the
    /// current scope.
    pub fn enter<T, F: FnOnce() -> T>(&self, f: F) -> T {
        CURRENT_RUNTIME.set(self, f)
    }

    /// Low level API to control the runtime.
    ///
    /// Run the scheduled tasks.
    ///
    /// The return value indicates whether there are still tasks in the queue.
    pub fn run(&self) -> bool {
        self.scheduler.executor.tick()
    }

    /// Low level API to control the runtime.
    ///
    /// Returns whether a task is scheduled to run, or a cancelled task waits
    /// to be dropped, so that [`run`](Self::run) has work to do.
    ///
    /// A loop driving several runtimes on one thread uses this to find the
    /// runtimes that a task of another one has woken.
    ///
    /// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`, and
    /// may change in any release.
    #[cfg(compio_sim)]
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn has_scheduled_tasks(&self) -> bool {
        self.scheduler.executor.has_task()
    }

    /// Returns the group that a task spawned now gets.
    ///
    /// See [`Executor::current_group`](compio_executor::Executor::current_group).
    ///
    /// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`, and
    /// may change in any release.
    #[cfg(compio_sim)]
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn current_group(&self) -> TaskGroup {
        self.scheduler.executor.current_group()
    }

    /// Runs `f` with `group` as the [current group](Self::current_group), so
    /// that the tasks it spawns, and in turn the tasks those spawn, join
    /// `group`.
    ///
    /// ```
    /// use compio_runtime::{Runtime, TaskGroup};
    ///
    /// let rt = Runtime::new().unwrap();
    /// let group = rt.block_on(async {
    ///     let rt = Runtime::current();
    ///     rt.with_group(TaskGroup(1), || {
    ///         compio_runtime::spawn(async { Runtime::current().current_group() })
    ///     })
    ///     .await
    /// });
    /// assert_eq!(group.unwrap(), TaskGroup(1));
    /// ```
    ///
    /// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`, and
    /// may change in any release.
    #[cfg(compio_sim)]
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn with_group<R>(&self, group: TaskGroup, f: impl FnOnce() -> R) -> R {
        self.scheduler.executor.with_group(group, f)
    }

    /// Cancels every task in `group`, and returns how many there are.
    ///
    /// Their futures are dropped before the runtime polls another task, and
    /// their [`JoinHandle`]s return [`JoinError::Cancelled`]. See
    /// [`Executor::cancel_group`](compio_executor::Executor::cancel_group).
    ///
    /// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`, and
    /// may change in any release.
    #[cfg(compio_sim)]
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn cancel_group(&self, group: TaskGroup) -> usize {
        self.scheduler.executor.cancel_group(group)
    }

    /// Low level API to control the runtime.
    ///
    /// Create a waker that always notifies the runtime when woken.
    pub fn waker(&self) -> Waker {
        self.driver.borrow().waker()
    }

    /// Block on the future till it completes.
    #[track_caller]
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.block_on_at(future, SpawnMeta::capture())
    }

    /// Block on the future till it completes, attributing the task it shows up
    /// as in the console to the given [`SpawnMeta`].
    ///
    /// This is for the runtimes compio blocks on itself, whose location points
    /// into compio rather than into the code of whoever set them running.
    pub fn block_on_at<F: Future>(&self, future: F, meta: SpawnMeta) -> F::Output {
        let future = console::instrument_block_on(meta, future);
        let result = catch_unwind(AssertUnwindSafe(|| {
            self.enter(|| {
                let waker = self.waker();
                let mut context = Context::from_waker(&waker);
                let mut future = std::pin::pin!(future);
                loop {
                    if let Poll::Ready(result) = future.as_mut().poll(&mut context) {
                        self.run();
                        return result;
                    }
                    let remaining_tasks = self.run();
                    if remaining_tasks {
                        self.poll_with(Some(Duration::ZERO));
                    } else {
                        self.poll();
                    }
                }
            })
        }));

        match result {
            Ok(output) => output,
            Err(payload) => {
                // Pending tasks must be cleared after the active unwind has
                // ended so their futures can be dropped safely.
                self.enter(|| self.scheduler.clear());
                resume_unwind(payload)
            }
        }
    }

    /// Spawns a new asynchronous task, returning a [`JoinHandle`] for it.
    ///
    /// Spawning a task enables the task to execute concurrently to other tasks.
    /// There is no guarantee that a spawned task will execute to completion.
    #[track_caller]
    pub fn spawn<F: Future + 'static>(&self, future: F) -> JoinHandle<F::Output> {
        self.spawn_at(future, SpawnMeta::capture())
    }

    /// Spawns a new asynchronous task, attributing it to `meta` instead of to
    /// the caller.
    ///
    /// Wrappers around [`spawn`] can use `meta` to track the original
    /// caller, so that [`tokio-console`] blames that caller instead of the
    /// wrapper. [`SpawnMeta`] only matters to the console, and is a
    /// zero-sized no-op without the `console` feature.
    ///
    /// [`spawn`]: Self::spawn
    /// [`tokio-console`]: crate::console
    pub fn spawn_at<F: Future + 'static>(
        &self,
        future: F,
        meta: SpawnMeta,
    ) -> JoinHandle<F::Output> {
        self.scheduler.executor.spawn_at(future, meta)
    }

    /// Returns the number of alive tasks in the runtime.
    ///
    /// This counts the tasks created by [`spawn`] and [`spawn_blocking`] that
    /// have not finished yet, whether they are scheduled to run or waiting to
    /// be woken. The future passed to [`block_on`] is not a task and is not
    /// counted.
    ///
    /// A finished or cancelled task stops being counted once the runtime has
    /// run it for the last time, which may be later than the moment its
    /// [`JoinHandle`] reports it.
    ///
    /// [`spawn`]: Self::spawn
    /// [`spawn_blocking`]: Self::spawn_blocking
    /// [`block_on`]: Self::block_on
    pub fn num_alive_tasks(&self) -> usize {
        self.scheduler.executor.num_alive_tasks()
    }

    /// Spawns a blocking task in the driver's thread pool, returning a handle
    /// for it.
    ///
    /// This thread pool is limited, and is also used by the driver for
    /// operations that don't have native asynchronous support. See
    /// [`ProactorBuilder::thread_pool_limit`]. If all threads are busy, the
    /// task is queued without waiting for a worker to become available.
    ///
    /// Dropping the returned [`JoinHandle`] cancels the task if it has not
    /// reached the pool. Once queued, it can still run to completion even if
    /// it had not started when the handle was dropped. Its result is discarded.
    #[track_caller]
    pub fn spawn_blocking<T: Send + 'static>(
        &self,
        f: impl (FnOnce() -> T) + Send + 'static,
    ) -> JoinHandle<T> {
        self.spawn_blocking_at(f, SpawnMeta::capture())
    }

    /// Spawns a blocking task in the driver's thread pool, attributing it to
    /// `meta` instead of to the caller. See [`spawn_blocking`] for details.
    ///
    /// See [`spawn_at`] for what `meta` is good for.
    ///
    /// [`spawn_at`]: Self::spawn_at
    pub fn spawn_blocking_at<T: Send + 'static>(
        &self,
        f: impl (FnOnce() -> T) + Send + 'static,
        meta: SpawnMeta,
    ) -> JoinHandle<T> {
        // The closure is what the console reports as the blocking task, so the
        // future waiting for it below is not reported at all.
        let f = console::instrument_blocking(meta, f);
        let driver = self.driver.clone();
        self.spawn_at(
            async move {
                let task = driver.borrow().dispatch_blocking(f);
                task.await
                    .resume_unwind()
                    .expect("the pool runs every queued task")
            },
            SpawnMeta::untracked(),
        )
    }

    /// Attach a raw file descriptor/handle/socket to the runtime.
    ///
    /// You only need this when authoring your own high-level APIs. High-level
    /// resources in this crate are attached automatically.
    pub fn attach(&self, fd: RawFd) -> io::Result<()> {
        self.driver.borrow_mut().attach(fd)
    }

    /// Submit an operation to the runtime.
    ///
    /// You only need this when authoring your own [`OpCode`].
    pub fn submit<T: OpCode + 'static>(&self, op: T) -> Submit<T> {
        Submit::new(self.driver.clone(), op)
    }

    /// Submit a multishot operation to the runtime.
    ///
    /// You only need this when authoring your own [`OpCode`].
    pub fn submit_multi<T: OpCode + 'static>(&self, op: T) -> SubmitMulti<T> {
        SubmitMulti::new(self.driver.clone(), op)
    }

    /// Flush the driver and return whether the driver has been notified.
    ///
    /// See [`Proactor::flush`] for more details.
    pub fn flush(&self) -> bool {
        self.driver.borrow_mut().flush()
    }

    /// Low level API to control the runtime.
    ///
    /// Get the timeout value to be passed to [`Proactor::poll`].
    ///
    /// Returns zero if a wake is deferred until the next driver poll.
    pub fn current_timeout(&self) -> Option<Duration> {
        if !self.scheduler.deferred.borrow().is_empty() {
            return Some(Duration::ZERO);
        }
        #[cfg(not(feature = "time"))]
        let timeout = None;
        #[cfg(feature = "time")]
        let timeout = self.timer_runtime.borrow().min_timeout();
        timeout
    }

    /// Low level API to control the runtime.
    ///
    /// Poll the inner proactor. It is equal to calling [`Runtime::poll_with`]
    /// with [`Runtime::current_timeout`].
    pub fn poll(&self) {
        instrument!(compio_log::Level::DEBUG, "poll");
        let timeout = self.current_timeout();
        debug!("timeout: {:?}", timeout);
        self.poll_with(timeout)
    }

    /// Low level API to control the runtime.
    ///
    /// Poll the inner proactor with a custom timeout.
    ///
    /// This does not block if a wake is deferred until the next driver poll.
    pub fn poll_with(&self, timeout: Option<Duration>) {
        instrument!(compio_log::Level::DEBUG, "poll_with");

        let timeout =
            if timeout != Some(Duration::ZERO) && !self.scheduler.deferred.borrow().is_empty() {
                Some(Duration::ZERO)
            } else {
                timeout
            };
        match self.driver.borrow_mut().poll(timeout) {
            Ok(()) => {}
            Err(e) => match e.kind() {
                io::ErrorKind::TimedOut | io::ErrorKind::Interrupted => {
                    debug!("expected error: {e}");
                }
                _ => panic!("{e:?}"),
            },
        }
        #[cfg(feature = "time")]
        self.timer_runtime.borrow_mut().wake();
        self.scheduler.wake_deferred();
    }

    /// Get buffer pool of the runtime.
    ///
    /// This will lazily initialize the pool at the first time it's accessed,
    /// and future access to the pool will be cheap and infallible.
    pub fn buffer_pool(&self) -> io::Result<BufferPool> {
        self.driver.borrow_mut().buffer_pool()
    }

    /// Transfer a fixed buffer pool to this runtime until shutdown.
    ///
    /// io_uring registers the buffers with the kernel. Other drivers use
    /// ordinary I/O. If a pool was already registered or configured with
    /// [`RuntimeBuilder::fixed_pool`], this returns
    /// [`io::ErrorKind::ResourceBusy`]. On failure the supplied pool is
    /// dropped.
    pub fn register_pool(&self, pool: FixedPool) -> io::Result<()> {
        self.driver.borrow_mut().register_pool(pool)
    }

    /// Take an empty buffer from this runtime's fixed pool without waiting.
    ///
    /// Returns `Ok(None)` if all buffers are in use. Use [`Self::fixed_buf`]
    /// to wait for one instead.
    ///
    /// Configure a pool with [`RuntimeBuilder::fixed_pool`] or register one
    /// with [`Self::register_pool`]. The first call initializes a pool
    /// configured on the builder.
    ///
    /// Fixed I/O must run on this runtime. Dropping the buffer or its last
    /// owned view returns the slot to the pool.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::NotFound`] if no pool was configured or
    /// registered. The first call can also fail to allocate or register the
    /// pool.
    pub fn try_fixed_buf(&self) -> io::Result<Option<FixedRef>> {
        self.driver.borrow_mut().try_fixed_buf()
    }

    /// Take an empty fixed buffer, waiting if all buffers are in use.
    ///
    /// Like [`Self::try_fixed_buf`], this initializes a configured pool on
    /// first use. The future does not keep the runtime alive or reserve a
    /// buffer before it is polled. Dropping a pending future cancels the wait.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::NotFound`] if no pool was configured or
    /// registered, or the pool shuts down while waiting. Allocation and
    /// registration errors are returned without waiting.
    pub fn fixed_buf(&self) -> FixedBufFuture {
        FixedBufFuture::new(&self.driver)
    }

    /// Enable a disabled io-uring instance after registering resources and
    /// before calling [`block_on`](Self::block_on).
    ///
    /// See [`ProactorBuilder::r_disabled`] and [`Proactor::enable_rings`].
    pub fn enable_rings(&self) -> io::Result<()> {
        self.driver.borrow_mut().enable_rings()
    }

    /// Register file descriptors for fixed-file operations.
    ///
    /// This is only supported on io-uring driver, and will return an
    /// [`Unsupported`] io error on all other drivers.
    ///
    /// [`Unsupported`]: std::io::ErrorKind::Unsupported
    pub fn register_files(&self, fds: &[RawFd]) -> io::Result<()> {
        self.driver.borrow_mut().register_files(fds)
    }

    /// Unregister previously registered file descriptors.
    ///
    /// This is only supported on io-uring driver, and will return an
    /// [`Unsupported`] io error on all other drivers.
    ///
    /// [`Unsupported`]: std::io::ErrorKind::Unsupported
    pub fn unregister_files(&self) -> io::Result<()> {
        self.driver.borrow_mut().unregister_files()
    }

    /// Register the personality for the runtime.
    ///
    /// This is only supported on io-uring driver, and will return an
    /// [`Unsupported`] io error on all other drivers.
    ///
    /// The returned personality can be used with
    /// [`FutureExt::with_personality`].
    ///
    /// [`Unsupported`]: std::io::ErrorKind::Unsupported
    pub fn register_personality(&self) -> io::Result<u16> {
        self.driver.borrow_mut().register_personality()
    }

    /// Unregister the given personality for the runtime.
    ///
    /// This is only supported on io-uring driver, and will return an
    /// [`Unsupported`] io error on all other drivers.
    ///
    /// [`Unsupported`]: std::io::ErrorKind::Unsupported
    pub fn unregister_personality(&self, personality: u16) -> io::Result<()> {
        self.driver.borrow_mut().unregister_personality(personality)
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // this is not the last runtime reference, no need to clear
        if Rc::strong_count(&self.scheduler) > 1 {
            return;
        }

        self.enter(|| self.scheduler.clear());
    }
}

impl AsRawFd for Runtime {
    fn as_raw_fd(&self) -> RawFd {
        self.driver.borrow().as_raw_fd()
    }
}

#[cfg(feature = "criterion")]
impl criterion::async_executor::AsyncExecutor for Runtime {
    fn block_on<T>(&self, future: impl Future<Output = T>) -> T {
        self.block_on(future)
    }
}

#[cfg(feature = "criterion")]
impl criterion::async_executor::AsyncExecutor for &Runtime {
    fn block_on<T>(&self, future: impl Future<Output = T>) -> T {
        (**self).block_on(future)
    }
}

/// Builder for [`Runtime`].
#[derive(Debug, Clone)]
pub struct RuntimeBuilder {
    proactor_builder: ProactorBuilder,
    thread_affinity: HashSet<usize>,
    executor_config: ExecutorConfig,
}

impl Default for RuntimeBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeBuilder {
    /// Create the builder with default config.
    pub fn new() -> Self {
        Self {
            proactor_builder: ProactorBuilder::new(),
            thread_affinity: HashSet::new(),
            executor_config: ExecutorConfig::default(),
        }
    }

    /// Replace proactor builder.
    pub fn with_proactor(&mut self, builder: ProactorBuilder) -> &mut Self {
        self.proactor_builder = builder;
        self
    }

    /// Configure a separate fixed buffer pool for each runtime built here.
    ///
    /// Allocation and registration wait until the first call to
    /// [`Runtime::fixed_buf`] or [`Runtime::try_fixed_buf`].
    /// This configures the underlying [`ProactorBuilder`], so call it after
    /// [`Self::with_proactor`] if using both. By default there is no fixed
    /// pool.
    pub fn fixed_pool(&mut self, builder: &FixedPoolBuilder) -> &mut Self {
        self.proactor_builder.fixed_pool(builder);
        self
    }

    /// Sets the thread affinity for the runtime.
    pub fn thread_affinity(&mut self, cpus: HashSet<usize>) -> &mut Self {
        self.thread_affinity = cpus;
        self
    }

    /// Sets the maximum number of task polls between checks for I/O and timers.
    ///
    /// Defaults to 61. This limit also applies when a
    /// [`tick_interval`](Self::tick_interval) is set.
    pub fn max_polls_per_tick(&mut self, max: u32) -> &mut Self {
        self.executor_config.max_polls_per_tick = max;
        self
    }

    /// Sets a target for the time spent polling tasks per scheduler tick.
    ///
    /// By default the poll limit is fixed. Setting a target starts the first
    /// tick at one poll. The scheduler then adjusts the limit up to
    /// [`max_polls_per_tick`](Self::max_polls_per_tick) using the runtime's
    /// [clock](Self::clock).
    ///
    /// A zero target limits ticks to one poll.
    pub fn tick_interval(&mut self, target: Duration) -> &mut Self {
        self.executor_config.tick_interval = Some(target);
        self
    }

    /// The size of the local queues, which is used to wake up tasks within the
    /// same thread.
    ///
    /// This is dynamically resized to avoid blocking.
    pub fn local_queue_size(&mut self, val: usize) -> &mut Self {
        self.executor_config.local_queue_size = val;
        self
    }

    /// Sets the [`Clock`] for adaptive scheduling and, with the `time` feature,
    /// timers. Defaults to [`Timer::System`].
    ///
    /// If the clock is paused, ticks consume no measured time and the poll
    /// limit can grow to [`max_polls_per_tick`](Self::max_polls_per_tick).
    pub fn clock(&mut self, clock: Arc<dyn Clock>) -> &mut Self {
        self.executor_config.timer = Timer::Custom(clock);
        self
    }

    /// Sets the [`Scheduler`] that decides the order in which runnable tasks
    /// are polled. By default they are polled in FIFO order.
    ///
    /// The factory is called once for every runtime built.
    ///
    /// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`, and
    /// may change in any release.
    #[cfg(compio_sim)]
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn scheduler(&mut self, factory: SchedulerFactory) -> &mut Self {
        self.executor_config.scheduler = Some(factory);
        self
    }

    /// Build [`Runtime`].
    pub fn build(&self) -> io::Result<Runtime> {
        let RuntimeBuilder {
            proactor_builder,
            thread_affinity,
            executor_config,
        } = self;

        if !thread_affinity.is_empty() {
            bind_to_cpu_set(thread_affinity);
        }
        let driver = proactor_builder.build()?;
        let executor = Executor::with_config(ExecutorConfig {
            waker: Some(driver.waker()),
            timer: executor_config.timer.clone(),
            #[cfg(compio_sim)]
            scheduler: executor_config.scheduler.clone(),
            ..*executor_config
        });
        Ok(Runtime {
            scheduler: Rc::new(Tasks {
                executor,
                deferred: RefCell::default(),
            }),
            driver: Rc::new(RefCell::new(driver)),
            #[cfg(feature = "time")]
            timer_runtime: Rc::new(RefCell::new(TimerRuntime::new(
                executor_config.timer.clone(),
            ))),
        })
    }
}

/// Spawns a new asynchronous task, returning a [`JoinHandle`] for it.
///
/// Spawning a task enables the task to execute concurrently to other tasks.
/// There is no guarantee that a spawned task will execute to completion.
///
/// ```
/// # compio_runtime::Runtime::new().unwrap().block_on(async {
/// use compio_runtime::ResumeUnwind;
///
/// let task = compio_runtime::spawn(async {
///     println!("Hello from a spawned task!");
///     42
/// });
///
/// assert_eq!(
///     task.await.resume_unwind().expect("shouldn't be cancelled"),
///     42
/// );
/// # })
/// ```
///
/// ## Panics
///
/// This method doesn't create runtime. It tries to obtain the current runtime
/// by [`Runtime::with_current`].
#[track_caller]
pub fn spawn<F: Future + 'static>(future: F) -> JoinHandle<F::Output> {
    // Capture outside of the closure: `#[track_caller]` does not reach into it,
    // so inlining this would attribute every task to the line above.
    let meta = SpawnMeta::capture();
    spawn_at(future, meta)
}

/// Spawns a new asynchronous task, attributing it to `meta` instead of to the
/// caller.
///
/// See [`Runtime::spawn_at`] for what `meta` is good for.
///
/// ## Panics
///
/// This method doesn't create runtime. It tries to obtain the current runtime
/// by [`Runtime::with_current`].
pub fn spawn_at<F: Future + 'static>(future: F, meta: SpawnMeta) -> JoinHandle<F::Output> {
    Runtime::with_current(|r| r.spawn_at(future, meta))
}

/// Spawns a blocking task on the current runtime's thread pool.
///
/// See [`Runtime::spawn_blocking`] for queueing and cancellation behavior.
///
/// ## Panics
///
/// This method doesn't create runtime. It tries to obtain the current runtime
/// by [`Runtime::with_current`].
#[track_caller]
pub fn spawn_blocking<T: Send + 'static>(
    f: impl (FnOnce() -> T) + Send + 'static,
) -> JoinHandle<T> {
    // See the note in `spawn` on why this is not inlined below.
    let meta = SpawnMeta::capture();
    spawn_blocking_at(f, meta)
}

/// Spawns a blocking task on the current runtime's thread pool, attributing
/// it to `meta` instead of to the caller.
///
/// See [`Runtime::spawn_at`] for what `meta` is good for.
///
/// ## Panics
///
/// This method doesn't create runtime. It tries to obtain the current runtime
/// by [`Runtime::with_current`].
pub fn spawn_blocking_at<T: Send + 'static>(
    f: impl (FnOnce() -> T) + Send + 'static,
    meta: SpawnMeta,
) -> JoinHandle<T> {
    Runtime::with_current(|r| r.spawn_blocking_at(f, meta))
}

/// Submit an operation to the current runtime, and return a future for it.
///
/// ## Panics
///
/// This method doesn't create runtime and will panic if it's not within a
/// runtime. It tries to obtain the current runtime with
/// [`Runtime::with_current`].
pub fn submit<T: OpCode + 'static>(op: T) -> Submit<T> {
    Runtime::with_current(|r| r.submit(op))
}

/// Submit a multishot operation to the current runtime, and return a stream for
/// it.
///
/// ## Panics
///
/// This method doesn't create runtime and will panic if it's not within a
/// runtime. It tries to obtain the current runtime with
/// [`Runtime::with_current`].
pub fn submit_multi<T: OpCode + 'static>(op: T) -> SubmitMulti<T> {
    Runtime::with_current(|r| r.submit_multi(op))
}

/// Register a fixed buffer pool with the current runtime.
///
/// See [`Runtime::register_pool`] for details.
///
/// # Panics
///
/// Panics if there is no current runtime.
pub fn register_pool(pool: FixedPool) -> io::Result<()> {
    Runtime::with_current(|r| r.register_pool(pool))
}

/// Check out a [`FixedRef`] from the current runtime.
pub trait FixedRefExt: Sized {
    /// Take an empty fixed buffer without waiting.
    ///
    /// Configure the pool with [`RuntimeBuilder::fixed_pool`] or
    /// [`register_pool`]. Returns `Ok(None)` if all buffers are in use.
    /// Use [`Self::get`] to wait for one instead.
    ///
    /// # Errors
    ///
    /// See [`Runtime::try_fixed_buf`] for initialization errors.
    ///
    /// # Panics
    ///
    /// Panics if there is no current runtime.
    fn try_get() -> io::Result<Option<Self>>;

    /// Take an empty fixed buffer, waiting if all buffers are in use.
    ///
    /// Dropping the buffer or its last owned view returns the slot to the
    /// pool. Dropping the pending future cancels the wait.
    ///
    /// # Errors
    ///
    /// See [`Runtime::fixed_buf`] for initialization and shutdown errors.
    ///
    /// # Panics
    ///
    /// Panics if there is no current runtime.
    fn get() -> FixedBufFuture;
}

impl FixedRefExt for FixedRef {
    fn try_get() -> io::Result<Option<Self>> {
        Runtime::with_current(Runtime::try_fixed_buf)
    }

    fn get() -> FixedBufFuture {
        Runtime::with_current(Runtime::fixed_buf)
    }
}

/// Register file descriptors for fixed-file operations with the current
/// runtime's io_uring instance.
///
/// This only works on `io_uring` driver. It will return an [`Unsupported`]
/// error on other drivers.
///
/// ## Panics
///
/// This method doesn't create runtime. It tries to obtain the current runtime
/// by [`Runtime::with_current`].
///
/// [`Unsupported`]: std::io::ErrorKind::Unsupported
pub fn register_files(fds: &[RawFd]) -> io::Result<()> {
    Runtime::with_current(|r| r.register_files(fds))
}

/// Unregister previously registered file descriptors from the current
/// runtime's io_uring instance.
///
/// This only works on `io_uring` driver. It will return an [`Unsupported`]
/// error on other drivers.
///
/// ## Panics
///
/// This method doesn't create runtime. It tries to obtain the current runtime
/// by [`Runtime::with_current`].
///
/// [`Unsupported`]: std::io::ErrorKind::Unsupported
pub fn unregister_files() -> io::Result<()> {
    Runtime::with_current(|r| r.unregister_files())
}
