//! Platform-specific drivers.
//!
//! Some types differ by compilation target.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(feature = "once_cell_try", feature(once_cell_try))]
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
    io,
    num::NonZero,
    task::{Poll, Waker},
    time::Duration,
};

use compio_buf::BufResult;
use compio_log::instrument;

mod control;
mod macros;
mod panic;

mod key;
pub use key::Key;

mod asyncify;
pub use asyncify::*;

mod fd;
pub use fd::*;

mod driver_type;
pub use driver_type::*;

mod sys;
pub use sys::{op, *};

mod cancel;
pub use cancel::*;

mod buffer_alloc;
pub use buffer_alloc::{BoxAllocator, BufferAllocator};

mod buffer_pool;
pub use buffer_pool::{BufferPool, BufferPoolBuilder, BufferRef};

mod fixed_pool;
pub use fixed_pool::{FixedBuf, FixedBufWaiter, FixedPool, FixedPoolBuilder, FixedRef};

use crate::{
    buffer_pool::BufferPools, fixed_pool::FixedPoolState, key::ErasedKey, panic::resume_unwind_io,
    sys::op::OpCodeFlag,
};

/// An operation that is pending or has completed immediately.
#[derive(Debug)]
pub enum PushEntry<K, R> {
    /// The handle to a pending operation.
    Pending(K),
    /// The result of the operation.
    Ready(R),
}

impl<K, R> PushEntry<K, R> {
    /// Get if the current variant is [`PushEntry::Ready`].
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    /// Take the ready variant if exists.
    pub fn take_ready(self) -> Option<R> {
        match self {
            Self::Pending(_) => None,
            Self::Ready(res) => Some(res),
        }
    }

    /// Map the [`PushEntry::Pending`] branch.
    pub fn map_pending<L>(self, f: impl FnOnce(K) -> L) -> PushEntry<L, R> {
        match self {
            Self::Pending(k) => PushEntry::Pending(f(k)),
            Self::Ready(r) => PushEntry::Ready(r),
        }
    }

    /// Map the [`PushEntry::Ready`] branch.
    pub fn map_ready<S>(self, f: impl FnOnce(R) -> S) -> PushEntry<K, S> {
        match self {
            Self::Pending(k) => PushEntry::Pending(k),
            Self::Ready(r) => PushEntry::Ready(f(r)),
        }
    }
}

/// Low-level actions of completion-based IO.
/// It owns the operations to keep the driver safe.
pub struct Proactor {
    // Dropped first, so that no operation uses the pools when they are freed.
    driver: Driver,
    buffer_pools: BufferPools,
    fixed_pool: FixedPoolState,
}

assert_not_impl!(Proactor, Send);
assert_not_impl!(Proactor, Sync);

impl Proactor {
    /// Create [`Proactor`] with 1024 entries.
    pub fn new() -> io::Result<Self> {
        Self::builder().build()
    }

    /// Create [`ProactorBuilder`] to config the proactor.
    pub fn builder() -> ProactorBuilder {
        ProactorBuilder::new()
    }

    fn with_builder(builder: &ProactorBuilder) -> io::Result<Self> {
        Ok(Self {
            driver: Driver::new(builder)?,
            buffer_pools: BufferPools::new(builder.buffer_pool),
            fixed_pool: match &builder.fixed_pool {
                Some(pool) => FixedPoolState::Uninit(pool.clone()),
                None => FixedPoolState::Empty,
            },
        })
    }

    /// Get a default [`Extra`] for underlying driver.
    pub fn default_extra(&self) -> Extra {
        Extra::new(&self.driver)
    }

    /// The current driver type.
    pub fn driver_type(&self) -> DriverType {
        self.driver.driver_type()
    }

    /// Run a task on the same workers as the driver's blocking operations.
    ///
    /// # Panics
    ///
    /// Panics if the pool's thread limit is zero.
    pub fn dispatch_blocking<D: Dispatchable>(&self, task: D) -> SpawnHandle<D::Output> {
        self.driver.blocking_pool().dispatch_with(&Oneshot, task)
    }

    /// Attach an fd to the driver.
    ///
    /// ## Platform specific
    /// * IOCP: it will be attached to the completion port. An fd could only be
    ///   attached to one driver, and could only be attached once, even if you
    ///   `try_clone` it.
    /// * io-uring & polling: it will do nothing but return `Ok(())`.
    pub fn attach(&mut self, fd: RawFd) -> io::Result<()> {
        self.driver.attach(fd)
    }

    /// Cancel an operation with the pushed [`Key`].
    ///
    /// Returns the result if the key is unique and the operation is completed.
    ///
    /// The cancellation is not reliable. The underlying operation may continue,
    /// but just don't return from [`Proactor::poll`].
    pub fn cancel<T: OpCode>(&mut self, key: Key<T>) -> Option<BufResult<usize, T>> {
        instrument!(compio_log::Level::DEBUG, "cancel", ?key);
        if key.set_cancelled() {
            return None;
        }
        if key.is_unique() && key.has_result() {
            let (res, buf) = key.take_result().into_parts();
            Some(BufResult(resume_unwind_io(res), buf))
        } else {
            self.driver.cancel(key.erase());
            None
        }
    }

    /// Cancel an operation with a [`Cancel`] token.
    ///
    /// Returns if a cancellation has been issued.
    ///
    /// The cancellation is not reliable. The underlying operation may continue,
    /// but just don't return from [`Proactor::pop`]. This will do nothing if
    /// the operation has already been completed or cancelled before.
    pub fn cancel_token(&mut self, token: Cancel) -> bool {
        instrument!(compio_log::Level::DEBUG, "cancel_token", ?token);

        let Some(key) = token.upgrade() else {
            return false;
        };
        if key.set_cancelled() || key.has_result() {
            return false;
        }
        self.driver.cancel(key);
        true
    }

    /// Create a [`Cancel`] that can be used to cancel the operation even
    /// without the key.
    ///
    /// This acts like a weak reference to the [`Key`], but can only be used to
    /// cancel the operation with [`Proactor::cancel_token`]. Extra copy of
    /// [`Key`] may cause [`Proactor::pop`] to panic while keys registered
    /// as [`Cancel`] will not. So this is useful in cases where you're not sure
    /// if the operation will be cancelled.
    pub fn register_cancel<T: OpCode>(&mut self, key: &Key<T>) -> Cancel {
        Cancel::new(key)
    }

    /// Push an operation into the driver, and return the unique key [`Key`],
    /// associated with it.
    pub fn push<T: sys::OpCode + 'static>(
        &mut self,
        op: T,
    ) -> PushEntry<Key<T>, BufResult<usize, T>> {
        self.push_with_extra(op, self.default_extra())
    }

    /// Push an operation into the driver with user-defined [`Extra`], and
    /// return the unique key [`Key`], associated with it.
    ///
    /// The operation completes with [`InvalidInput`] if `extra` was created
    /// for another driver type.
    ///
    /// [`InvalidInput`]: io::ErrorKind::InvalidInput
    pub fn push_with_extra<T: sys::OpCode + 'static>(
        &mut self,
        op: T,
        extra: Extra,
    ) -> PushEntry<Key<T>, BufResult<usize, T>> {
        let driver_type = self.driver_type();
        if extra.driver_type() != driver_type {
            let err = io::Error::new(
                io::ErrorKind::InvalidInput,
                "`Extra` was created for another driver type",
            );
            return PushEntry::Ready(BufResult(Err(err), op));
        }
        if let Some(buf) = op.fixed_buffer()
            && !self.fixed_pool.owns(buf)
        {
            let err = io::Error::new(io::ErrorKind::InvalidInput, "foreign fixed buffer pool");
            return PushEntry::Ready(BufResult(Err(err), op));
        }
        let key = Key::new(op, extra, driver_type);
        match self.driver.push(key.clone().erase()) {
            Poll::Pending => PushEntry::Pending(key),
            Poll::Ready(res) => {
                key.borrow().set_result(res);
                PushEntry::Ready(key.take_result())
            }
        }
    }

    /// Flush the pushed operations to the kernel. It is roughly equivalent to
    /// calling [`poll`](Proactor::poll) with `Some(Duration::ZERO)` on
    /// io-uring, but is only needed if you're waiting on the driver fd with an
    /// external event loop.
    ///
    /// The return value indicates if the driver is in notified state, which
    /// means the driver is already notified by the user and should not be
    /// waited infinitely.
    ///
    /// This method resets the internal notified state, so that the waker to the
    /// driver will wake up the driver fd through syscalls after this method is
    /// called.
    ///
    /// With [`IOPOLL`](ProactorBuilder::iopoll), this always returns `true`.
    /// Drive completions with [`poll`](Self::poll) instead of waiting on the
    /// ring fd.
    pub fn flush(&mut self) -> bool {
        self.driver.flush()
    }

    /// Poll the driver and get completed entries.
    /// You need to call [`Proactor::pop`] to get the pushed
    /// operations.
    pub fn poll(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.driver.poll(timeout)
    }

    /// Get the pushed operations from the completion entries.
    ///
    /// # Panics
    ///
    /// This function will panic if the [`Key`] is not unique or if the
    /// operation is blocking and it panicked in the thread pool.
    pub fn pop<T: OpCode>(&mut self, key: Key<T>) -> PushEntry<Key<T>, BufResult<usize, T>> {
        instrument!(compio_log::Level::DEBUG, "pop", ?key);
        if key.has_result() {
            let (res, buf) = key.take_result().into_parts();
            PushEntry::Ready(BufResult(resume_unwind_io(res), buf))
        } else {
            PushEntry::Pending(key)
        }
    }

    /// Get the pushed operations from the completion entries along the
    /// [`Extra`] associated.
    ///
    /// # Panics
    ///
    /// This function will panic if the [`Key`] is not unique or if the
    /// operation is blocking and it panicked in the thread pool.
    pub fn pop_with_extra<T: OpCode>(
        &mut self,
        key: Key<T>,
    ) -> PushEntry<Key<T>, (BufResult<usize, T>, Extra)> {
        instrument!(compio_log::Level::DEBUG, "pop", ?key);
        if key.has_result() {
            let extra = key.swap_extra(self.default_extra());
            let (res, buf) = key.take_result().into_parts();
            PushEntry::Ready((BufResult(resume_unwind_io(res), buf), extra))
        } else {
            PushEntry::Pending(key)
        }
    }

    /// Get one completion entry for a multishot operation. If it returns
    /// [`None`], the user should call [`Proactor::pop_with_extra`] to get the
    /// final result of the operation.
    pub fn pop_multishot<T: OpCode>(&mut self, key: &Key<T>) -> Option<BufResult<usize, Extra>> {
        instrument!(compio_log::Level::DEBUG, "pop_multishot", ?key);
        self.driver.pop_multishot(key)
    }

    /// Update the waker of the specified op.
    pub fn update_waker<T>(&mut self, op: &Key<T>, waker: &Waker) {
        op.set_waker(waker);
    }

    /// Create a waker to interrupt the inner driver.
    pub fn waker(&self) -> Waker {
        self.driver.waker()
    }

    /// Enable an io-uring instance created with
    /// [`r_disabled`](ProactorBuilder::r_disabled) after registering resources.
    ///
    /// This can only be done once. Other drivers return
    /// [`Unsupported`](io::ErrorKind::Unsupported).
    pub fn enable_rings(&mut self) -> io::Result<()> {
        #[cfg(io_uring)]
        if let Some(driver) = self.driver.as_iour_mut() {
            return driver.enable_rings();
        }
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Register file descriptors for fixed-file operations with io_uring.
    ///
    /// This only works on `io_uring` driver. It will return an [`Unsupported`]
    /// error on other drivers.
    ///
    /// [`Unsupported`]: std::io::ErrorKind::Unsupported
    pub fn register_files(&self, fds: &[RawFd]) -> io::Result<()> {
        fn unsupported(_: &[RawFd]) -> io::Error {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "Fixed-file registration is only supported on io-uring driver",
            )
        }

        #[cfg(io_uring)]
        match self.driver.as_iour() {
            Some(iour) => iour.register_files(fds),
            None => Err(unsupported(fds)),
        }

        #[cfg(not(io_uring))]
        Err(unsupported(fds))
    }

    /// Unregister previously registered file descriptors.
    ///
    /// This only works on `io_uring` driver. It will return an [`Unsupported`]
    /// error on other drivers.
    ///
    /// [`Unsupported`]: std::io::ErrorKind::Unsupported
    pub fn unregister_files(&self) -> io::Result<()> {
        fn unsupported() -> io::Error {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "Fixed-file unregistration is only supported on io-uring driver",
            )
        }

        #[cfg(io_uring)]
        match self.driver.as_iour() {
            Some(iour) => iour.unregister_files(),
            None => Err(unsupported()),
        }

        #[cfg(not(io_uring))]
        Err(unsupported())
    }

    /// Register a new personality in io-uring driver.
    ///
    /// Returns the personality id, which can be used with
    /// [`Extra::set_personality`] to set the personality for an operation.
    ///
    /// This only works on `io_uring` driver. It will return an [`Unsupported`]
    /// error on other drivers. See [`Submitter::register_personality`] for
    /// more.
    ///
    /// [`Unsupported`]: std::io::ErrorKind::Unsupported
    /// [`Submitter::register_personality`]: https://docs.rs/io-uring/latest/io_uring/struct.Submitter.html#method.register_personality
    pub fn register_personality(&self) -> io::Result<u16> {
        fn unsupported() -> io::Error {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "Personality is only supported on io-uring driver",
            )
        }

        #[cfg(io_uring)]
        match self.driver.as_iour() {
            Some(iour) => iour.register_personality(),
            None => Err(unsupported()),
        }

        #[cfg(not(io_uring))]
        Err(unsupported())
    }

    /// Unregister the given personality in io-uring driver.
    ///
    /// This only works on `io_uring` driver. It will return an [`Unsupported`]
    /// error on other drivers. See [`Submitter::unregister_personality`] for
    /// more.
    ///
    /// [`Unsupported`]: std::io::ErrorKind::Unsupported
    /// [`Submitter::unregister_personality`]: https://docs.rs/io-uring/latest/io_uring/struct.Submitter.html#method.unregister_personality
    pub fn unregister_personality(&self, personality: u16) -> io::Result<()> {
        fn unsupported(_: u16) -> io::Error {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "Personality is only supported on io-uring driver",
            )
        }

        #[cfg(io_uring)]
        match self.driver.as_iour() {
            Some(iour) => iour.unregister_personality(personality),
            None => Err(unsupported(personality)),
        }

        #[cfg(not(io_uring))]
        Err(unsupported(personality))
    }

    /// Get the default buffer pool of the driver.
    ///
    /// This will lazily initialize the pool at the first time it's accessed,
    /// and future access to the pool will be cheap and infallible.
    pub fn buffer_pool(&mut self) -> io::Result<BufferPool> {
        self.buffer_pools.default_pool(&mut self.driver)
    }

    /// Create a buffer pool owned by this proactor until
    /// [`Self::release_buffer_pool`] or the proactor is dropped.
    ///
    /// On io-uring the buffers are registered as a buffer ring the kernel
    /// selects from. Without recvmsg multishot (Linux 6.0), or if the ring
    /// cannot be registered, the pool falls back to user space; see
    /// `BufferPool::is_io_uring`.
    pub fn create_buffer_pool(&mut self, builder: &BufferPoolBuilder) -> io::Result<BufferPool> {
        self.buffer_pools.create(&mut self.driver, builder)
    }

    /// Release a buffer pool created by [`Self::create_buffer_pool`].
    ///
    /// New operations can no longer use the pool, and the operations tracked
    /// with [`Self::cancel_on_release`] are cancelled. The memory is freed once
    /// every operation that may use it has ended. Releasing a pool again does
    /// nothing; the default pool and pools of other proactors cannot be
    /// released.
    pub fn release_buffer_pool(&mut self, pool: &BufferPool) -> io::Result<()> {
        for op in self.buffer_pools.release(&mut self.driver, pool)? {
            self.cancel_token(op);
        }
        Ok(())
    }

    /// Whether the buffer pool belongs to this proactor.
    pub fn owns_buffer_pool(&self, pool: &BufferPool) -> bool {
        self.buffer_pools.owns(pool)
    }

    /// Cancel the operation when the buffer pool is released.
    pub fn cancel_on_release<T: OpCode>(&mut self, pool: &BufferPool, key: &Key<T>) {
        if !self.buffer_pools.is_default(pool) {
            pool.track(self.register_cancel(key));
        }
    }

    /// Transfer a fixed pool to this proactor until shutdown. Returns
    /// [`io::ErrorKind::ResourceBusy`] if a pool was configured on the builder
    /// or already registered.
    ///
    /// io-uring registers the slots with the kernel. Other drivers use ordinary
    /// I/O. On failure the supplied pool is dropped.
    pub fn register_pool(&mut self, pool: FixedPool) -> io::Result<()> {
        if !matches!(self.fixed_pool, FixedPoolState::Empty) {
            return Err(io::ErrorKind::ResourceBusy.into());
        }
        self.fixed_pool.init(&mut self.driver, pool)
    }

    /// Take an empty fixed buffer without waiting.
    ///
    /// Returns `Ok(None)` if all slots are in use. Use [`Self::fixed_buf`]
    /// to register a waker instead. Dropping a buffer returns it to the pool.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::NotFound`] if no pool was configured or
    /// registered. The first call initializes a configured pool, retrying on
    /// subsequent calls if initialization fails.
    pub fn try_fixed_buf(&mut self) -> io::Result<Option<FixedRef>> {
        self.fixed_pool.pop(&mut self.driver)
    }

    /// Take an empty fixed buffer or register `waker` if all slots are in use.
    ///
    /// Keep the returned [`FixedBufWaiter`] and call [`FixedBufWaiter::poll`]
    /// when woken. Returning a buffer wakes one waiter. Dropping the proactor
    /// wakes all remaining waiters.
    ///
    /// When borrowing the proactor through a guard, use
    /// [`FixedBufWaiter::checkout`] to release it before cloning `waker`.
    ///
    /// # Errors
    ///
    /// Returns the same configuration and initialization errors as
    /// [`Self::try_fixed_buf`].
    pub fn fixed_buf(&mut self, waker: &Waker) -> io::Result<PushEntry<FixedBufWaiter, FixedRef>> {
        FixedBufWaiter::checkout(self, waker)
    }
}

impl AsRawFd for Proactor {
    fn as_raw_fd(&self) -> RawFd {
        self.driver.as_raw_fd()
    }
}

/// A completed operation returning ownership of its key to the driver.
#[derive(Debug)]
pub(crate) struct Entry {
    key: ErasedKey,
    result: io::Result<usize>,
}

impl Entry {
    pub(crate) fn new(key: ErasedKey, result: io::Result<usize>) -> Self {
        Self { key, result }
    }

    #[allow(dead_code)]
    pub fn user_data(&self) -> usize {
        self.key.as_raw()
    }

    #[allow(dead_code)]
    pub fn into_key(self) -> ErasedKey {
        self.key
    }

    pub fn notify(self) {
        let mut op = self.key.borrow();
        // Blocking fallbacks have no CQE. Clear any metadata from a reused
        // Extra.
        #[cfg(io_uring)]
        {
            let extra = op.extra_mut();
            extra.set_flags(0);
            #[cfg(feature = "io-uring-cqe32")]
            extra.set_big_cqe([0; 2]);
        }
        op.set_result(self.result);
    }
}

#[derive(Debug, Clone)]
enum ThreadPoolBuilder {
    Create { limit: usize, recv_limit: Duration },
    Reuse(AsyncifyPool),
}

impl Default for ThreadPoolBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ThreadPoolBuilder {
    pub fn new() -> Self {
        Self::Create {
            limit: 256,
            recv_limit: Duration::from_secs(60),
        }
    }

    fn create_or_reuse<C: Callback>(&self, callback: C) -> AsyncifyPool<C> {
        match self {
            Self::Create { limit, recv_limit } => AsyncifyPool::new(*limit, *recv_limit, callback),
            Self::Reuse(pool) => pool.with_callback(callback),
        }
    }
}

/// Builder for [`Proactor`].
#[derive(Debug, Clone)]
pub struct ProactorBuilder {
    capacity: u32,
    pool_builder: ThreadPoolBuilder,
    iopoll: bool,
    hybrid_iopoll: bool,
    sqpoll_idle: Option<Duration>,
    sqpoll_cpu: Option<u32>,
    cqsize: Option<u32>,
    clamp: bool,
    attach_wq: Option<RawFd>,
    r_disabled: bool,
    submit_all: bool,
    no_sqarray: bool,
    single_issuer: bool,
    coop_taskrun: bool,
    taskrun_flag: bool,
    defer_taskrun: bool,
    eventfd: Option<RawFd>,
    driver_type: Option<DriverType>,
    drop_timeout: Duration,
    op_flags: OpCodeFlag,
    buffer_pool: BufferPoolBuilder,
    fixed_pool: Option<FixedPoolBuilder>,
}

// SAFETY: `RawFd` is thread safe.
unsafe impl Send for ProactorBuilder {}
unsafe impl Sync for ProactorBuilder {}

impl Default for ProactorBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ProactorBuilder {
    /// Create the builder with default config.
    pub fn new() -> Self {
        Self {
            capacity: 1024,
            pool_builder: ThreadPoolBuilder::new(),
            iopoll: false,
            hybrid_iopoll: false,
            sqpoll_idle: None,
            sqpoll_cpu: None,
            cqsize: None,
            clamp: false,
            attach_wq: None,
            r_disabled: false,
            submit_all: false,
            no_sqarray: false,
            single_issuer: false,
            coop_taskrun: false,
            taskrun_flag: false,
            defer_taskrun: false,
            eventfd: None,
            driver_type: None,
            drop_timeout: Duration::from_secs(5),
            op_flags: OpCodeFlag::empty(),
            buffer_pool: BufferPoolBuilder::new(),
            fixed_pool: None,
        }
    }

    /// Set the capacity of the inner event queue or submission queue, if
    /// exists. The default value is 1024.
    pub fn capacity(&mut self, capacity: u32) -> &mut Self {
        self.capacity = capacity;
        self
    }

    /// Set the completion queue size of io-uring driver. The value should be
    /// greater than `capacity`.
    pub fn cqsize(&mut self, cqsize: u32) -> &mut Self {
        self.cqsize = Some(cqsize);
        self
    }

    /// Clamp the io-uring submission and completion queue sizes to the
    /// kernel limits instead of failing to build an oversized ring.
    pub fn clamp(&mut self, enable: bool) -> &mut Self {
        self.clamp = enable;
        self
    }

    /// Set the thread number limit of the inner thread pool, if exists. The
    /// default value is 256.
    ///
    /// It will be ignored if `reuse_thread_pool` is set.
    ///
    /// Warning: some operations don't work if the limit is set to zero:
    /// * `Asyncify` needs thread pool.
    /// * Operations except `Recv*`, `Send*`, `Connect`, `Accept` may need
    ///   thread pool.
    pub fn thread_pool_limit(&mut self, value: usize) -> &mut Self {
        if let ThreadPoolBuilder::Create { limit, .. } = &mut self.pool_builder {
            *limit = value;
        }
        self
    }

    /// Set the waiting timeout of the inner thread, if exists. The default is
    /// 60 seconds.
    ///
    /// It will be ignored if `reuse_thread_pool` is set.
    pub fn thread_pool_recv_timeout(&mut self, timeout: Duration) -> &mut Self {
        if let ThreadPoolBuilder::Create { recv_limit, .. } = &mut self.pool_builder {
            *recv_limit = timeout;
        }
        self
    }

    /// Set to reuse an existing [`AsyncifyPool`] in this proactor.
    pub fn reuse_thread_pool(&mut self, pool: AsyncifyPool) -> &mut Self {
        self.pool_builder = ThreadPoolBuilder::Reuse(pool);
        self
    }

    /// Force reuse the thread pool for each proactor created by this builder,
    /// even `reuse_thread_pool` is not set.
    pub fn force_reuse_thread_pool(&mut self) -> &mut Self {
        self.reuse_thread_pool(self.create_or_get_thread_pool());
        self
    }

    /// Create or reuse the thread pool from the config.
    pub fn create_or_get_thread_pool(&self) -> AsyncifyPool {
        self.pool_builder.create_or_reuse(Oneshot)
    }

    /// Poll the storage device for io-uring completions instead of relying
    /// on interrupts. This trades CPU time for lower latency.
    ///
    /// Use a dedicated ring for direct I/O. Reads and writes require
    /// `O_DIRECT` and a filesystem and device that support polling. Most
    /// other opcodes, including socket operations, are not supported.
    /// Use [`Proactor::poll`] to drive completions, not the ring fd.
    pub fn iopoll(&mut self, enable: bool) -> &mut Self {
        self.iopoll = enable;
        self
    }

    /// Enable [`IOPOLL`](Self::iopoll) with a short delay before the kernel
    /// starts polling, based on the expected I/O latency (Linux 6.13+).
    ///
    /// This implies `iopoll` even if it was not set separately.
    pub fn hybrid_iopoll(&mut self, enable: bool) -> &mut Self {
        self.hybrid_iopoll = enable;
        self
    }

    /// Set `io-uring` sqpoll idle duration,
    ///
    /// This will also enable io-uring's sqpoll feature.
    ///
    /// # Notes
    ///
    /// - Only effective when the `io-uring` feature is enabled
    /// - `idle` must be >= 1ms, otherwise sqpoll idle will be set to 0 ms
    /// - `idle` will be rounded down
    pub fn sqpoll_idle(&mut self, idle: Duration) -> &mut Self {
        self.sqpoll_idle = Some(idle);
        self
    }

    /// Set CPU affinity for the `io-uring` SQPOLL thread when SQPOLL is
    /// enabled.
    ///
    /// This is only applied when SQPOLL is enabled with
    /// [`sqpoll_idle`](Self::sqpoll_idle).
    ///
    /// # Notes
    ///
    /// - Only effective when the `io-uring` feature is enabled
    /// - `cpu` must be less than the number of cpus in the system, otherwise it
    ///   will return an error when building the proactor.
    pub fn sqpoll_cpu(&mut self, cpu: u32) -> &mut Self {
        self.sqpoll_cpu = Some(cpu);
        self
    }

    /// Share another io-uring instance's kernel worker pool. Keep `fd` open
    /// until [`build`](Self::build) returns. This does not share Compio's
    /// [`AsyncifyPool`].
    pub fn attach_wq(&mut self, fd: RawFd) -> &mut Self {
        self.attach_wq = Some(fd);
        self
    }

    /// Create the io-uring instance with submissions disabled (Linux 5.10+).
    ///
    /// Register resources, then call [`Proactor::enable_rings`] before
    /// submitting operations or polling. When using a runtime, call
    /// `Runtime::enable_rings` before `block_on`.
    pub fn r_disabled(&mut self, enable: bool) -> &mut Self {
        self.r_disabled = enable;
        self
    }

    /// Continue submitting an io-uring batch after a submission error
    /// (Linux 5.18+). Failed operations still report their errors.
    pub fn submit_all(&mut self, enable: bool) -> &mut Self {
        self.submit_all = enable;
        self
    }

    /// Let io-uring consume submission entries in order without a separate
    /// index array (Linux 6.6+).
    pub fn no_sqarray(&mut self, enable: bool) -> &mut Self {
        self.no_sqarray = enable;
        self
    }

    /// Set the `io-uring` single issuer hint.
    ///
    /// # Notes
    ///
    /// - Available since Linux Kernel 6.0.
    /// - Only effective when the `io-uring` feature is enabled
    pub fn single_issuer(&mut self, enable: bool) -> &mut Self {
        self.single_issuer = enable;
        self
    }

    /// Optimize performance for most cases, especially compio is a single
    /// thread runtime.
    ///
    /// However, it can't run with sqpoll feature.
    ///
    /// # Notes
    ///
    /// - Available since Linux Kernel 5.19.
    /// - Only effective when the `io-uring` feature is enabled
    pub fn coop_taskrun(&mut self, enable: bool) -> &mut Self {
        self.coop_taskrun = enable;
        self
    }

    /// Allows io-uring driver to know if any cqe's are available when try to
    /// push an sqe to the submission queue.
    ///
    /// Use this with [`coop_taskrun`](Self::coop_taskrun). The driver enables
    /// it automatically when [`defer_taskrun`](Self::defer_taskrun) is active.
    ///
    /// # Notes
    ///
    /// - Available since Linux Kernel 5.19.
    /// - Only effective when the `io-uring` feature is enabled
    pub fn taskrun_flag(&mut self, enable: bool) -> &mut Self {
        self.taskrun_flag = enable;
        self
    }

    /// Defer io-uring task work until the driver enters the kernel to wait for
    /// completions.
    ///
    /// This is only applied when [`single_issuer`](Self::single_issuer) is
    /// enabled. The kernel requires `IORING_SETUP_SINGLE_ISSUER` for
    /// `IORING_SETUP_DEFER_TASKRUN`. The driver also enables
    /// [`taskrun_flag`](Self::taskrun_flag) so nonblocking polls can process
    /// deferred completions.
    ///
    /// # Notes
    ///
    /// - Available since Linux Kernel 6.1.
    /// - Only effective when the `io-uring` feature is enabled
    pub fn defer_taskrun(&mut self, enable: bool) -> &mut Self {
        self.defer_taskrun = enable;
        self
    }

    /// Register an eventfd to io-uring.
    ///
    /// # Notes
    ///
    /// - Only effective when the `io-uring` feature is enabled
    pub fn register_eventfd(&mut self, fd: RawFd) -> &mut Self {
        self.eventfd = Some(fd);
        self
    }

    /// Set which io-uring [`OpCode`] must be supported by the driver.
    ///
    /// Support for io-uring opcodes varies by kernel version. Setting this
    /// will force the driver to check for support of the specified opcodes, and
    /// when any of them are not supported:
    ///
    /// - Fallback to `polling` driver if it is enabled, or
    /// - Return an [`Unsupported`] error when building the proactor otherwise.
    ///
    /// # Notes
    ///
    /// - Only effective when the `io-uring` feature is enabled
    /// - [`OpCodeFlag`] is a bitflag struct, you can combine multiple opcodes
    ///   with bitwise OR or use [`OpCodeFlag::all`] to require all opcodes to
    ///   be supported.
    ///
    /// [`Unsupported`]: std::io::ErrorKind::Unsupported
    pub fn detect_opcode_support(&mut self, flags: OpCodeFlag) -> &mut Self {
        self.op_flags = flags;
        self
    }

    /// Force a driver type to use.
    ///
    /// It is ignored if the fusion driver is disabled.
    pub fn driver_type(&mut self, t: DriverType) -> &mut Self {
        self.driver_type = Some(t);
        self
    }

    /// Set how long a dropped [`Proactor`] waits for its in-flight operations
    /// to be cancelled and released.
    ///
    /// Operations that are still in flight after this timeout are leaked,
    /// because the kernel or a blocking worker may still be accessing their
    /// buffers. The default is 5 seconds.
    pub fn drop_timeout(&mut self, timeout: Duration) -> &mut Self {
        self.drop_timeout = timeout;
        self
    }

    /// Number of buffers in the default buffer pool.
    ///
    /// `size` will be rounded up if it's not power of 2.
    ///
    /// Default to be `8`.
    pub fn buffer_pool_size(&mut self, size: NonZero<u16>) -> &mut Self {
        self.buffer_pool.count(size.get());
        self
    }

    /// Length of each buffer in the default buffer pool.
    ///
    /// Default to be `8192`.
    pub fn buffer_pool_buffer_len(&mut self, size: usize) -> &mut Self {
        self.buffer_pool.buffer_len(size);
        self
    }

    /// Set the allocator for buffer pool.
    ///
    /// This is different from the std's unstable `Allocator` trait: it's purely
    /// static and doesn't take an instance at all. This means implementation
    /// should be global (e.g., `Global`, `malloc` or `mmap`).
    ///
    /// Default to [`BoxAllocator`].
    ///
    /// # Note
    ///
    /// Default allocator performs [very poor] when using managed i/o on Zen 3,
    /// possibly due to [a bug related to FSRM]. If you observe such a problem,
    /// try swap the allocator to a mmap-based one may solve it.
    ///
    /// [very poor]: https://github.com/compio-rs/compio/issues/472
    /// [a bug related to FSRM]: https://bugs.launchpad.net/ubuntu/+source/glibc/+bug/2030515
    pub fn buffer_pool_allocator<A: BufferAllocator>(&mut self) -> &mut Self {
        self.buffer_pool.allocator::<A>();
        self
    }

    /// Configure a separate fixed pool for each proactor. Allocation and
    /// registration wait until the first call to [`Proactor::fixed_buf`] or
    /// [`Proactor::try_fixed_buf`]. By default no pool is configured.
    pub fn fixed_pool(&mut self, builder: &FixedPoolBuilder) -> &mut Self {
        self.fixed_pool = Some(builder.clone());
        self
    }

    /// Build the [`Proactor`].
    pub fn build(&self) -> io::Result<Proactor> {
        Proactor::with_builder(self)
    }
}

mod seal {
    use std::io;

    use compio_buf::BufResult;

    pub(crate) trait Seal {}

    impl Seal for io::Error {}
    impl<T> Seal for io::Result<T> {}
    impl<T, B> Seal for BufResult<T, B> {}
}

/// Extension trait for [`io::Error`] and results with it.
#[allow(private_bounds)]
pub trait ErrorExt: seal::Seal {
    #[doc(hidden)]
    fn as_io_error(&self) -> Option<&io::Error>;

    /// Whether the error or result is cancelled.
    fn is_cancelled(&self) -> bool {
        #[cfg(unix)]
        const CANCEL_ERROR: i32 = libc::ECANCELED;
        #[cfg(windows)]
        const CANCEL_ERROR: i32 = windows_sys::Win32::Foundation::ERROR_OPERATION_ABORTED as _;

        self.as_io_error()
            .and_then(io::Error::raw_os_error)
            .is_some_and(|e| e == CANCEL_ERROR)
    }

    /// Whether the error means a buffer pool has no available buffer.
    ///
    /// On io-uring every `ENOBUFS` completion reports this, since the kernel
    /// uses it for an empty buffer ring.
    fn is_buffer_exhausted(&self) -> bool {
        self.as_io_error()
            .and_then(io::Error::get_ref)
            .is_some_and(|e| e.is::<buffer_pool::Exhausted>())
    }
}

impl ErrorExt for io::Error {
    fn as_io_error(&self) -> Option<&io::Error> {
        Some(self)
    }
}

impl<T> ErrorExt for io::Result<T> {
    fn as_io_error(&self) -> Option<&io::Error> {
        self.as_ref().err()
    }
}

impl<T, B> ErrorExt for BufResult<T, B> {
    fn as_io_error(&self) -> Option<&io::Error> {
        self.0.as_io_error()
    }
}
