use std::{
    marker::PhantomData,
    panic::AssertUnwindSafe,
    sync::Arc,
    time::{Duration, Instant},
};

use super::CancelOnDrop;
use crate::sys::{extra::IourExtra, prelude::*};

mod_use![op, notify];

cfg_select! {
    feature = "io-uring-cqe32" => {
        use io_uring::cqueue::Entry32 as CEntry;
    }
    _ => {
        use io_uring::cqueue::Entry as CEntry;
    }
}

cfg_select! {
    feature = "io-uring-sqe128" => {
        use io_uring::squeue::Entry128 as SEntry;
    }
    _ => {
        use io_uring::squeue::Entry as SEntry;
    }
}

use flume::{Receiver, Sender};
use io_uring::{
    EnterFlags, IoUring,
    cqueue::more,
    opcode::{AsyncCancel, AsyncCancel2, Close, OpenAt, PollAdd},
    types::{CancelBuilder, Fd, SubmitArgs, Timespec},
};
use slotmap::{DefaultKey, SlotMap};

use crate::{
    AsyncifyPool, DriverType, Entry, ProactorBuilder,
    key::{BorrowedKey, ErasedKey},
    op::OpCodeFlag,
    panic::catch_unwind_io,
    sys::pal::is_kernel_at_least,
};

bitflags::bitflags! {
    /// Mutable driver state tracked as a small bit set.
    #[derive(Clone, Copy)]
    struct DriverFlags: u8 {
        /// The multishot notifier `PollAdd` is no longer armed and must be
        /// re-pushed before the next wait.
        const NEED_PUSH_NOTIFIER = 1 << 0;
        /// Set `IORING_ENTER_NO_IOWAIT` on blocking waits so an idle ring is not
        /// charged as iowait. Enabled only when SQPOLL is unused and the kernel
        /// reports `IORING_FEAT_NO_IOWAIT` (since 6.15).
        ///
        /// See io_uring_enter(2):
        /// <https://man7.org/linux/man-pages/man2/io_uring_enter.2.html>
        const NO_IOWAIT = 1 << 1;
        /// Ordinary interrupt-driven rings can reap CQEs without entering.
        const SKIP_EMPTY_ENTER = 1 << 2;

        /// Do not hand operations to a ring that cannot submit them yet.
        const DISABLED = 1 << 3;
    }
}

/// Low-level driver of io-uring.
pub(crate) struct Driver {
    inner: IoUring<SEntry, CEntry>,
    notifier: Notifier,
    pool: AsyncifyPool,
    completed_tx: Sender<Entry>,
    completed_rx: Receiver<Entry>,
    flags: DriverFlags,
    drop_timeout: Duration,
    /// Keys leaked via `into_raw()` into io_uring user_data.
    in_flight: SlotMap<DefaultKey, usize>,
    _p: PhantomData<ErasedKey>,
}

/// How [`Driver::drain_completions`] should treat completed operations.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CompletionMode {
    /// Hand completions to their futures.
    Poll,
    /// Release completions without waking anything during driver shutdown.
    Drop,
}

impl Driver {
    const CANCEL: u64 = u64::MAX;
    const NOTIFY: u64 = u64::MAX - 1;

    pub fn new(builder: &ProactorBuilder) -> io::Result<Self> {
        instrument!(compio_log::Level::TRACE, "new", ?builder);
        trace!("new iour driver");
        let iopoll = builder.iopoll || builder.hybrid_iopoll;
        if iopoll {
            let allowed =
                OpCodeFlag::Read | OpCodeFlag::Readv | OpCodeFlag::Write | OpCodeFlag::Writev;
            if !allowed.contains(builder.op_flags) {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "requested opcodes are unavailable with IOPOLL",
                ));
            }
        }
        // if op_flags is empty, this loop will not run
        for code in builder.op_flags.get_codes() {
            if !is_op_supported(code) {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("io-uring does not support opcode {code:?}({code})"),
                ));
            }
        }
        let notifier = Notifier::new()?;
        let mut io_uring_builder = IoUring::builder();
        if iopoll {
            io_uring_builder.setup_iopoll();
        }
        if builder.hybrid_iopoll {
            io_uring_builder.setup_hybrid_iopoll();
        }
        if builder.clamp {
            io_uring_builder.setup_clamp();
        }
        if let Some(fd) = builder.attach_wq {
            io_uring_builder.setup_attach_wq(fd);
        }
        if builder.r_disabled {
            io_uring_builder.setup_r_disabled();
        }
        if builder.submit_all {
            io_uring_builder.setup_submit_all();
        }
        if builder.no_sqarray {
            io_uring_builder.setup_no_sqarray();
        }
        if let Some(sqpoll_idle) = builder.sqpoll_idle {
            io_uring_builder.setup_sqpoll(sqpoll_idle.as_millis() as _);
            if let Some(cpu) = builder.sqpoll_cpu {
                io_uring_builder.setup_sqpoll_cpu(cpu);
            }
        }
        if builder.single_issuer {
            io_uring_builder.setup_single_issuer();
        }
        let defer_taskrun = builder.single_issuer && builder.defer_taskrun;
        if defer_taskrun {
            io_uring_builder.setup_defer_taskrun();
        }
        if builder.coop_taskrun {
            io_uring_builder.setup_coop_taskrun();
        }
        // A notified poll requests zero completions. The submitter needs
        // SQ_TASKRUN to set GETEVENTS and run deferred completions in that
        // case.
        if builder.taskrun_flag || defer_taskrun {
            io_uring_builder.setup_taskrun_flag();
        }
        if let Some(cqsize) = builder.cqsize {
            io_uring_builder.setup_cqsize(cqsize);
        }
        io_uring_builder.dontfork();

        let inner = io_uring_builder.build(builder.capacity)?;

        let submitter = inner.submitter();

        if let Some(fd) = builder.eventfd {
            submitter.register_eventfd(fd)?;
        }

        let (completed_tx, completed_rx) = flume::unbounded();

        // NO_IOWAIT needs kernel 6.15+ (the IORING_FEAT_NO_IOWAIT feature bit)
        // and is meaningless under SQPOLL: the polling thread, not an `enter`
        // wait, drives submission, so there is no CQE wait to mark.
        let mut flags = DriverFlags::empty();
        flags.set(DriverFlags::NEED_PUSH_NOTIFIER, !iopoll);
        flags.set(DriverFlags::DISABLED, builder.r_disabled);
        flags.set(
            DriverFlags::NO_IOWAIT,
            builder.sqpoll_idle.is_none() && inner.params().is_feature_no_iowait(),
        );
        flags.set(
            DriverFlags::SKIP_EMPTY_ENTER,
            !(inner.params().is_setup_sqpoll()
                || inner.params().is_setup_iopoll()
                || builder.coop_taskrun
                || (builder.single_issuer && builder.defer_taskrun)),
        );

        Ok(Self {
            inner,
            notifier,
            completed_tx,
            completed_rx,
            pool: builder.create_or_get_thread_pool(),
            flags,
            drop_timeout: builder.drop_timeout,
            in_flight: SlotMap::new(),
            _p: PhantomData,
        })
    }

    pub fn driver_type(&self) -> DriverType {
        DriverType::IoUring
    }

    #[allow(dead_code)]
    pub fn as_iour(&self) -> Option<&Self> {
        Some(self)
    }

    #[allow(dead_code)]
    pub fn as_iour_mut(&mut self) -> Option<&mut Self> {
        Some(self)
    }

    pub fn enable_rings(&mut self) -> io::Result<()> {
        self.inner.submitter().register_enable_rings()?;
        self.flags.remove(DriverFlags::DISABLED);
        Ok(())
    }

    fn check_enabled(&self) -> io::Result<()> {
        if self.flags.contains(DriverFlags::DISABLED) {
            return Err(io::Error::from_raw_os_error(libc::EBADFD));
        }
        Ok(())
    }

    pub fn register_files(&self, fds: &[RawFd]) -> io::Result<()> {
        self.inner.submitter().register_files(fds)?;
        Ok(())
    }

    pub fn unregister_files(&self) -> io::Result<()> {
        self.inner.submitter().unregister_files()?;
        Ok(())
    }

    pub fn register_personality(&self) -> io::Result<u16> {
        self.inner.submitter().register_personality()
    }

    pub fn unregister_personality(&self, personality: u16) -> io::Result<()> {
        self.inner.submitter().unregister_personality(personality)
    }

    pub(in crate::sys) fn inner(&mut self) -> &mut IoUring<SEntry, CEntry> {
        &mut self.inner
    }

    // Auto means that it choose to wait or not automatically.
    fn submit_auto(&mut self, timeout: Option<Duration>, need_wait: bool) -> io::Result<()> {
        instrument!(compio_log::Level::TRACE, "submit_auto", ?timeout);

        // when taskrun is true, there are completed cqes wait to handle, no
        // need to block the submit
        let want_sqe = if !need_wait
            || self.inner.params().is_setup_iopoll()
            || self.inner.submission().taskrun()
        {
            0
        } else {
            1
        };

        // Only a wait that can actually sleep is charged as iowait; a zero
        // timeout (the drain calls from `push_raw`/`flush`) returns
        // immediately, so it keeps the plain combined path.
        //
        // On the sleeping path, opt out of iowait accounting (see
        // `DriverFlags::NO_IOWAIT`) by carrying NO_IOWAIT on the same
        // submit-and-wait `enter`.
        let can_block = want_sqe > 0 && timeout != Some(Duration::ZERO);
        let res = if self.flags.contains(DriverFlags::NO_IOWAIT) && can_block {
            self.submit_and_wait_no_iowait(want_sqe, timeout)
        } else {
            self.submit_and_wait(want_sqe, timeout)
        };
        trace!("submit result: {res:?}");
        match res {
            Ok(_) => {
                if want_sqe > 0 && self.inner.completion().is_empty() {
                    Err(io::ErrorKind::TimedOut.into())
                } else {
                    Ok(())
                }
            }
            Err(e) => match e.raw_os_error() {
                Some(libc::ETIME) => Err(io::ErrorKind::TimedOut.into()),
                Some(libc::EBUSY) | Some(libc::EAGAIN) => Err(io::ErrorKind::Interrupted.into()),
                _ => Err(e),
            },
        }
    }

    /// The combined submit+wait. Used for zero-timeout drains and when
    /// `NO_IOWAIT` is unavailable.
    fn submit_and_wait(&self, want_sqe: usize, timeout: Option<Duration>) -> io::Result<usize> {
        if let Some(duration) = timeout {
            let timespec = timespec(duration);
            let args = SubmitArgs::new().timespec(&timespec);
            self.inner.submitter().submit_with_args(want_sqe, &args)
        } else {
            self.inner.submit_and_wait(want_sqe)
        }
    }

    /// Submit the pending SQEs and wait on completions in a single `enter`
    /// carrying `IORING_ENTER_NO_IOWAIT` so the wait is not charged as iowait
    /// (see `DriverFlags::NO_IOWAIT`). The crate's `submit_*` helpers cannot
    /// add custom `EnterFlags`, so this drops to the raw `enter` with
    /// `to_submit = sq_len()` instead of the combined `submit_and_wait`.
    fn submit_and_wait_no_iowait(
        &mut self,
        want_sqe: usize,
        timeout: Option<Duration>,
    ) -> io::Result<usize> {
        // Publish the SQ tail and read how many staged SQEs to submit this
        // call.
        let to_submit = self.inner.submission().len() as u32;
        let submitter = self.inner.submitter();
        if let Some(duration) = timeout {
            let timespec = timespec(duration);
            let args = SubmitArgs::new().timespec(&timespec);
            let flags = EnterFlags::EXT_ARG | EnterFlags::GETEVENTS | EnterFlags::NO_IOWAIT;
            // SAFETY: `args` outlives the call; the SQ is synced and holds
            // `to_submit` valid SQEs.
            unsafe { submitter.enter(to_submit, want_sqe as u32, flags.bits(), Some(&args)) }
        } else {
            let flags = EnterFlags::GETEVENTS | EnterFlags::NO_IOWAIT;
            // SAFETY: the SQ is synced and holds `to_submit` valid SQEs; no arg
            // payload is referenced.
            unsafe {
                submitter.enter::<libc::sigset_t>(to_submit, want_sqe as u32, flags.bits(), None)
            }
        }
    }

    fn poll_blocking(&mut self) -> bool {
        let mut has_entry = false;
        while let Ok(entry) = self.completed_rx.try_recv() {
            entry.notify();
            has_entry = true;
        }
        has_entry
    }

    fn poll_entries(&mut self) -> bool {
        self.drain_completions(CompletionMode::Poll)
    }

    /// Drain the completion queue.
    ///
    /// `Poll` hands completed entries to their futures. `Drop` releases them
    /// without waking anything, because the kernel has confirmed it is done
    /// with them.
    fn drain_completions(&mut self, mode: CompletionMode) -> bool {
        let cqueue = self.inner.completion();
        let has_entry = !cqueue.is_empty();
        for entry in cqueue {
            let user_data = entry.user_data();
            match user_data {
                Self::CANCEL => {}
                Self::NOTIFY => {
                    if mode == CompletionMode::Poll {
                        let flags = entry.flags();
                        if !more(flags) {
                            self.flags.insert(DriverFlags::NEED_PUSH_NOTIFIER);
                        }
                        if let Err(e) = self.notifier.clear() {
                            error!("failed to clear notifier: {e:?}");
                        }
                    }
                }
                _ => {
                    let flags = entry.flags();
                    if more(flags) {
                        let key = unsafe { BorrowedKey::from_raw(user_data as _) };
                        let mut key = key.borrow();
                        let mut extra: crate::sys::Extra = IourExtra::new().into();
                        extra.set_flags(flags);
                        #[cfg(feature = "io-uring-cqe32")]
                        extra.set_big_cqe(*entry.big_cqe());
                        unsafe {
                            key.carrier
                                .push_multishot(create_result(entry.result()), extra);
                        }
                        if mode == CompletionMode::Poll {
                            key.wake_by_ref();
                        }
                    } else {
                        let entry = create_entry(entry);
                        let owned = Self::remove_in_flight(&mut self.in_flight, &entry.key, mode);
                        match mode {
                            CompletionMode::Poll => entry.notify(),
                            CompletionMode::Drop => Self::release_on_drop(entry, owned),
                        }
                    }
                }
            }
        }
        has_entry
    }

    pub(in crate::sys) fn default_extra(&self) -> IourExtra {
        IourExtra::new()
    }

    pub fn attach(&mut self, _fd: RawFd) -> io::Result<()> {
        Ok(())
    }

    pub fn cancel(&mut self, key: ErasedKey) {
        instrument!(compio_log::Level::TRACE, "cancel", ?key);
        trace!("cancel RawOp");
        // IOPOLL does not support AsyncCancel. Keep the key until its CQE.
        if self.inner.params().is_setup_iopoll() {
            return;
        }
        unsafe {
            #[allow(clippy::useless_conversion)]
            if self
                .inner
                .submission()
                .push(
                    &AsyncCancel::new(key.as_raw() as _)
                        .build()
                        .user_data(Self::CANCEL)
                        .into(),
                )
                .is_err()
            {
                warn!("could not push AsyncCancel entry");
            }
        }
    }

    fn push_raw_with_key(&mut self, entry: SEntry, key: ErasedKey) -> io::Result<()> {
        // Leak and record the key first, so that queueing the SQE is the last
        // step: nothing may fail or panic once the kernel holds `user_data`.
        // `as_iour_mut` runs before anything is recorded.
        let user_data = key.as_raw();
        {
            let mut op = key.borrow();
            let extra = op.extra_mut().as_iour_mut();
            extra.set_in_flight(self.in_flight.insert(user_data));
        }
        key.into_raw();

        if let Err(e) = self.push_raw(entry.user_data(user_data as _)) {
            // SAFETY: the SQE was not queued, so the reference leaked above is
            // still ours.
            let key = unsafe { ErasedKey::from_raw(user_data) };
            Self::remove_in_flight(&mut self.in_flight, &key);
            return Err(e);
        }
        Ok(())
    }

    /// Returns true when some entries have been submitted to the kernel.
    fn push_entry(&mut self, entry: &SEntry) -> io::Result<bool> {
        let mut flushed = false;
        loop {
            let mut squeue = self.inner.submission();
            if unsafe { squeue.push(entry) }.is_ok() {
                squeue.sync();
                return Ok(flushed);
            }
            drop(squeue);
            match self.submit_auto(Some(Duration::ZERO), true) {
                Ok(()) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e),
            }
            flushed = true;
        }
    }

    fn push_raw(&mut self, entry: SEntry) -> io::Result<()> {
        if self.push_entry(&entry)? {
            // If the CQEs are consumed here, we should make the driver aware of
            // it. We should not mask `awake` here, otherwise the driver may
            // wait for the next event indefinitely.
            //
            // Anyway it is not a hot path, so we can afford an extra `write`
            // syscall here.
            if self.poll_entries() {
                self.notifier.waker().wake();
            }
        }
        Ok(())
    }

    fn can_submit(&self, code: u8) -> bool {
        // File setup and teardown cannot use a polled ring. Use the existing
        // blocking path, in particular to release the fd owned by Close.
        if self.inner.params().is_setup_iopoll() && matches!(code, OpenAt::CODE | Close::CODE) {
            return false;
        }
        is_op_supported(code)
    }

    pub fn push(&mut self, key: ErasedKey) -> Poll<io::Result<usize>> {
        instrument!(compio_log::Level::TRACE, "push", ?key);
        self.check_enabled()?;
        let mut op_entry = key.borrow().create_entry::<false>();
        let mut has_fallbacked = false;
        loop {
            trace!(fallback = has_fallbacked, "push entry");
            match op_entry {
                OpEntry::Submission(entry) => {
                    if self.can_submit(entry.get_opcode() as _) {
                        #[allow(clippy::useless_conversion)]
                        self.push_raw_with_key(entry.into(), key)?;
                    } else if !has_fallbacked {
                        op_entry = key.borrow().create_entry::<true>();
                        has_fallbacked = true;
                        continue;
                    } else {
                        self.push_blocking(key);
                    }
                }
                #[cfg(feature = "io-uring-sqe128")]
                OpEntry::Submission128(entry) => {
                    if self.can_submit(entry.get_opcode() as _) {
                        self.push_raw_with_key(entry, key)?;
                    } else if !has_fallbacked {
                        op_entry = key.borrow().create_entry::<true>();
                        has_fallbacked = true;
                        continue;
                    } else {
                        self.push_blocking(key);
                    }
                }
                OpEntry::Blocking => self.push_blocking(key),
            }
            break;
        }
        Poll::Pending
    }

    fn push_blocking(&mut self, key: ErasedKey) {
        let waker = self.waker();
        let completed = self.completed_tx.clone();
        // SAFETY: we're submitting into the driver, so it's safe to freeze
        // here.
        let mut key = unsafe { key.freeze() };
        let closure = move || {
            let res = catch_unwind_io(AssertUnwindSafe(|| key.as_mut().carrier.call_blocking()));
            let _ = completed.send(Entry::new(key.into_inner(), res));
            waker.wake();
        };
        self.pool.enqueue(closure);
    }

    pub fn flush(&mut self) -> bool {
        let succeed = self.submit_auto(Some(Duration::ZERO), false).is_ok();
        // If submission failed, return true to let the driver wake up
        // immediately.
        !succeed | self.notifier.reset() | self.inner.params().is_setup_iopoll()
    }

    fn needs_enter(&mut self, timeout: Option<Duration>, need_wait: bool) -> bool {
        // A zero timeout alone can still request a completion or report a
        // timeout.
        if !self.in_flight.is_empty()
            || need_wait
            || timeout != Some(Duration::ZERO)
            || !self.flags.contains(DriverFlags::SKIP_EMPTY_ENTER)
        {
            return true;
        }

        // Notifier and cancellation SQEs are not tracked in `in_flight`.
        let sq = self.inner.submission();
        !sq.is_empty() || sq.cq_overflow() || sq.taskrun()
    }

    pub fn poll(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        instrument!(compio_log::Level::TRACE, "poll", ?timeout);
        self.check_enabled()?;

        if self.poll_blocking() {
            return Ok(());
        }

        trace!("start polling");

        let need_wait = !self.notifier.reset();

        if self.flags.contains(DriverFlags::NEED_PUSH_NOTIFIER) {
            #[allow(clippy::useless_conversion)]
            self.push_raw(
                PollAdd::new(Fd(self.notifier.as_raw_fd()), libc::POLLIN as _)
                    .multi(true)
                    .build()
                    .user_data(Self::NOTIFY)
                    .into(),
            )?;
            self.flags.remove(DriverFlags::NEED_PUSH_NOTIFIER);
        }

        if self.inner.params().is_setup_iopoll() {
            self.poll_iopoll(timeout, need_wait)?;
        } else if self.needs_enter(timeout, need_wait) {
            self.submit_auto(timeout, need_wait)?;
        }

        self.notifier.set_awake();
        self.poll_entries();
        self.notifier.set_awake();

        Ok(())
    }

    // IOPOLL neither accepts PollAdd nor observes the enter timeout. Park on
    // the eventfd when idle; otherwise reap with min_complete = 0 so a wake or
    // a timer can interrupt polling even if the device has not completed yet.
    fn poll_iopoll(&mut self, timeout: Option<Duration>, need_wait: bool) -> io::Result<()> {
        if self.in_flight.is_empty() {
            if need_wait {
                self.notifier.wait(timeout)?;
            }
        } else {
            let deadline = timeout.and_then(|duration| Instant::now().checked_add(duration));
            loop {
                self.submit_auto(None, false)?;
                if !need_wait || self.notifier.reset() {
                    break;
                }
                if !self.inner.completion().is_empty() {
                    return Ok(());
                }
                if deadline.is_some_and(|end| Instant::now() >= end) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
            }
        }
        self.notifier.clear()
    }

    pub fn waker(&self) -> Waker {
        self.notifier.waker()
    }

    pub fn pop_multishot(
        &mut self,
        key: &ErasedKey,
    ) -> Option<BufResult<usize, crate::sys::Extra>> {
        key.borrow().carrier.pop_multishot()
    }

    /// Take an op out of the `in_flight` map. The slot lives in the op's
    /// extra, and is only set while the op is in flight.
    ///
    /// Returns whether the driver still owned the leaked key reference.
    fn remove_in_flight(
        in_flight: &mut SlotMap<DefaultKey, usize>,
        key: &ErasedKey,
        mode: CompletionMode,
    ) -> bool {
        let Some(slot) = key.borrow().extra_mut().as_iour_mut().take_in_flight() else {
            return false;
        };
        let removed = in_flight.remove(slot);
        debug_assert!(
            mode == CompletionMode::Drop || removed == Some(key.as_raw()),
            "in-flight slot does not point at the completing key"
        );
        removed.is_some()
    }

    /// Release a terminal completion during shutdown, without waking anything.
    fn release_on_drop(entry: Entry, owned: bool) {
        let key = entry.into_key();
        if owned {
            drop(key);
        } else {
            warn!("terminal CQE for an op not in flight; leaking its key");
            let _ = key.into_raw();
        }
    }

    /// Reap completions without waking any future.
    fn reap_completed_for_drop(&mut self) {
        self.drain_completions(CompletionMode::Drop);
    }

    /// Ask the kernel to cancel everything still in flight.
    fn cancel_in_flight(&mut self) {
        if self.in_flight.is_empty() || self.inner.params().is_setup_iopoll() {
            return;
        }

        if is_kernel_at_least((5, 19)) {
            // One request cancels every matching request.
            let entry = AsyncCancel2::new(CancelBuilder::any())
                .build()
                .user_data(Self::CANCEL);
            #[allow(clippy::useless_conversion)]
            if let Err(e) = self.push_cancel_entry(entry.into()) {
                warn!("could not push AsyncCancel2 entry: {e:?}");
            }
        } else {
            // Before 5.19 only per-user_data cancellation is available.
            let user_data: Vec<_> = self.in_flight.values().copied().collect();
            let mut failed = 0;
            for user_data in user_data {
                let entry = AsyncCancel::new(user_data as _)
                    .build()
                    .user_data(Self::CANCEL);
                #[allow(clippy::useless_conversion)]
                if let Err(e) = self.push_cancel_entry(entry.into()) {
                    trace!("could not push AsyncCancel entry: {e:?}");
                    failed += 1;
                }
            }
            if failed > 0 {
                warn!("could not request cancellation for {failed} in-flight op(s)");
            }
        }
    }

    fn push_cancel_entry(&mut self, entry: SEntry) -> io::Result<()> {
        // Completions produced by a flush are reaped by the shutdown loop, so
        // there is nothing to do here beyond pushing the entry.
        self.push_entry(&entry)?;
        Ok(())
    }

    /// Wait until at least one completion arrives or `timeout` expires.
    fn wait_for_completion(&mut self, timeout: Duration) -> io::Result<()> {
        if self.inner.params().is_setup_iopoll() {
            // The shutdown loop owns the deadline.
            return self.submit_auto(None, false);
        }
        let timespec = timespec(timeout);
        let args = SubmitArgs::new().timespec(&timespec);
        self.inner.submitter().submit_with_args(1, &args)?;
        Ok(())
    }
}

impl AsRawFd for Driver {
    fn as_raw_fd(&self) -> RawFd {
        self.inner.as_raw_fd()
    }
}

impl CancelOnDrop for Driver {
    const KIND: &'static str = "io_uring";

    fn reap_pending(&mut self) -> usize {
        self.reap_completed_for_drop();
        self.in_flight.len()
    }

    fn cancel_pending(&mut self) {
        self.cancel_in_flight();
    }

    fn wait_pending(&mut self, timeout: Duration) -> io::Result<()> {
        match self.wait_for_completion(timeout) {
            Ok(()) => Ok(()),
            Err(e) if e.raw_os_error() == Some(libc::ETIME) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let timeout = self.drop_timeout;
        self.shutdown(timeout);
    }
}

fn create_entry(cq_entry: CEntry) -> Entry {
    let result = cq_entry.result();
    let result = create_result(result);
    let key = unsafe { ErasedKey::from_raw(cq_entry.user_data() as _) };
    let mut entry = Entry::new(key, result);
    entry.set_flags(cq_entry.flags());
    #[cfg(feature = "io-uring-cqe32")]
    entry.set_big_cqe(*cq_entry.big_cqe());

    entry
}

fn create_result(result: i32) -> io::Result<usize> {
    if result < 0 {
        // ENOBUFS indicates the io_uring buffer pool has no available buffer.
        if -result == libc::ENOBUFS {
            Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                "buffer ring has no available buffer",
            ))
        } else {
            Err(io::Error::from_raw_os_error(-result))
        }
    } else {
        Ok(result as _)
    }
}

fn timespec(duration: std::time::Duration) -> Timespec {
    Timespec::new()
        .sec(duration.as_secs())
        .nsec(duration.subsec_nanos())
}
