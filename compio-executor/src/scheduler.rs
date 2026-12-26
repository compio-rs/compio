use std::{
    fmt::{self, Debug},
    sync::Arc,
};

use slotmap::{Key, KeyData};

use crate::queue::TaskId;

/// An opaque identity of a live task within one executor.
///
/// Keys are deterministic: the same program with the same inputs, polled in
/// the same order, gets the same keys. A key is not reused for another task
/// of the same executor while the first one is alive. Nothing else about the
/// value is guaranteed; [`as_u64`](Self::as_u64) is meant for logging and as
/// a map key.
///
/// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`, and may
/// change in any release.
#[cfg_attr(docsrs, doc(cfg(compio_sim)))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskKey(u64);

impl TaskKey {
    /// The key as an integer, for logging or as a map key.
    pub fn as_u64(self) -> u64 {
        self.0
    }
}

impl From<TaskId> for TaskKey {
    #[inline(always)]
    fn from(id: TaskId) -> Self {
        Self(id.data().as_ffi())
    }
}

impl From<TaskKey> for TaskId {
    #[inline(always)]
    fn from(key: TaskKey) -> Self {
        KeyData::from_ffi(key.0).into()
    }
}

/// Decides the order in which runnable tasks are polled.
///
/// The executor still tracks which tasks are runnable, so a task is never
/// handed to [`schedule`](Self::schedule) again before
/// [`next`](Self::next) returned it.
///
/// The methods are called while the executor is updating its task queue. They
/// must not spawn, wake or cancel tasks, or otherwise call back into the
/// executor; debug builds panic if they do.
///
/// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`, and may
/// change in any release.
#[cfg_attr(docsrs, doc(cfg(compio_sim)))]
pub trait Scheduler: 'static {
    /// The task `key` became runnable: it was spawned, or woken while not
    /// queued.
    fn schedule(&mut self, key: TaskKey);

    /// Returns the task to poll next.
    ///
    /// This must return `Some` while a task handed to
    /// [`schedule`](Self::schedule) has not been returned since. It may return
    /// a task that has left the executor in the meantime (see
    /// [`remove`](Self::remove)); the executor skips it and asks again.
    fn next(&mut self) -> Option<TaskKey>;

    /// The task `key` left the executor: it finished or was cancelled.
    ///
    /// It may still be queued here. Does nothing by default.
    fn remove(&mut self, key: TaskKey) {
        let _ = key;
    }
}

/// Builds a [`Scheduler`] for each executor created from one configuration.
///
/// A factory rather than a scheduler, because a configuration can be cloned
/// and used to build executors on several threads, each of which needs its
/// own scheduler.
///
/// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`, and may
/// change in any release.
#[cfg_attr(docsrs, doc(cfg(compio_sim)))]
#[derive(Clone)]
pub struct SchedulerFactory(Arc<dyn Fn() -> Box<dyn Scheduler> + Send + Sync>);

impl SchedulerFactory {
    /// Creates a factory that calls `f` once per executor.
    pub fn new(f: impl Fn() -> Box<dyn Scheduler> + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    pub(crate) fn build(&self) -> Box<dyn Scheduler> {
        (self.0)()
    }
}

impl Debug for SchedulerFactory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SchedulerFactory").finish_non_exhaustive()
    }
}
